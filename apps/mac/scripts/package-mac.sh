#!/usr/bin/env bash
# Build Atype (release) and package it for a GitHub release. Does not touch /Applications.
#   cd apps/mac && bun run app:package
#
# Output in apps/mac/ (Apple silicon):
#   Atype-<version>-macos-arm64.zip              download for a first install
#   Atype-<version>-macos-arm64.app.tar.gz       in-app updater bundle
#   Atype-<version>-macos-arm64.app.tar.gz.sig   its updater signature
#   latest.json                                  updater feed (points at the v<version> release)
#
# Code signing: ad-hoc unless APPLE_SIGNING_IDENTITY is set (Developer ID).
# Notarization: Tauri notarizes and staples during the build when APPLE_API_KEY,
#   APPLE_API_ISSUER and APPLE_API_KEY_PATH (or APPLE_ID, APPLE_PASSWORD and
#   APPLE_TEAM_ID) are set; otherwise set NOTARY_PROFILE to a notarytool
#   keychain profile and this script notarizes and staples the app itself.
#   Either way it happens before the zip and the updater bundle are made.
# Updater signing: the password-protected key in the synced Google Drive folder
#   My Drive/app-signing-keys/Atype/ (atype-updater.key and
#   atype-updater.key.password). Override the folder with ATYPE_UPDATER_KEY_DIR,
#   or pass TAURI_SIGNING_PRIVATE_KEY_PATH / TAURI_SIGNING_PRIVATE_KEY_PASSWORD.
#   Without a key the updater files are skipped (with a warning).
# Release notes for latest.json: RELEASE_NOTES_FILE (Markdown), default "Atype <version>".
set -euo pipefail
cd "$(dirname "$0")/.."

REPO="yck2024/Atype"

bun install
bun run tauri build

APP_DIR="src-tauri/target/release/bundle/macos"
APP="$APP_DIR/Atype.app"
[ -d "$APP" ] || { echo "Build output not found: $APP" >&2; exit 1; }

VERSION="$(sed -n 's/^[[:space:]]*"version":[[:space:]]*"\([^"]*\)".*/\1/p' src-tauri/tauri.conf.json | head -n 1)"
[ -n "$VERSION" ] || { echo "Cannot read version from src-tauri/tauri.conf.json" >&2; exit 1; }

# --- Notarization (Developer ID builds only) ---------------------------------
NOTARIZED=no
if xcrun stapler validate -q "$APP" >/dev/null 2>&1; then
  NOTARIZED=yes
elif [ -n "${NOTARY_PROFILE:-}" ]; then
  NOTARIZE_DIR="$(mktemp -d)"
  trap 'rm -rf "$NOTARIZE_DIR"' EXIT
  ditto -c -k --sequesterRsrc --keepParent "$APP" "$NOTARIZE_DIR/Atype.zip"
  xcrun notarytool submit "$NOTARIZE_DIR/Atype.zip" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$APP"
  NOTARIZED=yes
fi

# --- Download zip -------------------------------------------------------------
ZIP="Atype-${VERSION}-macos-arm64.zip"
rm -f "$ZIP"
ditto -c -k --sequesterRsrc --keepParent "$APP" "$ZIP"

# --- Updater bundle, signature and latest.json --------------------------------
UPDATER_TGZ="Atype-${VERSION}-macos-arm64.app.tar.gz"
rm -f "$UPDATER_TGZ" "$UPDATER_TGZ.sig" latest.json

find_key_dir() {
  if [ -n "${ATYPE_UPDATER_KEY_DIR:-}" ]; then
    echo "$ATYPE_UPDATER_KEY_DIR"
    return
  fi
  local dir
  for dir in "$HOME"/Library/CloudStorage/GoogleDrive-*/"My Drive"/app-signing-keys/Atype; do
    if [ -f "$dir/atype-updater.key" ]; then
      echo "$dir"
      return
    fi
  done
}

KEY_PATH="${TAURI_SIGNING_PRIVATE_KEY_PATH:-}"
KEY_DIR=""
if [ -z "$KEY_PATH" ]; then
  KEY_DIR="$(find_key_dir)"
  [ -n "$KEY_DIR" ] && KEY_PATH="$KEY_DIR/atype-updater.key"
fi

UPDATER=no
if [ -n "$KEY_PATH" ] && [ -f "$KEY_PATH" ]; then
  # The updater unpacks the archive and drops its first path component, so
  # Atype.app/ must be the top entry, with no AppleDouble (._*) files.
  COPYFILE_DISABLE=1 tar --no-mac-metadata -C "$APP_DIR" -czf "$UPDATER_TGZ" Atype.app

  if [ -z "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" ] && [ -n "$KEY_DIR" ] \
    && [ -f "$KEY_DIR/atype-updater.key.password" ]; then
    TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$(cat "$KEY_DIR/atype-updater.key.password")"
  fi
  # The key and password reach the signer through its environment only.
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" \
    TAURI_SIGNING_PRIVATE_KEY_PATH="$KEY_PATH" \
    bun run tauri signer sign "$UPDATER_TGZ" >/dev/null
  unset TAURI_SIGNING_PRIVATE_KEY_PASSWORD
  [ -s "$UPDATER_TGZ.sig" ] || { echo "Updater signature was not written: $UPDATER_TGZ.sig" >&2; exit 1; }

  NOTES="Atype ${VERSION}"
  if [ -n "${RELEASE_NOTES_FILE:-}" ]; then
    NOTES="$(cat "$RELEASE_NOTES_FILE")"
  fi
  ATYPE_VERSION="$VERSION" \
    ATYPE_NOTES="$NOTES" \
    ATYPE_SIGNATURE="$(cat "$UPDATER_TGZ.sig")" \
    ATYPE_URL="https://github.com/${REPO}/releases/download/v${VERSION}/${UPDATER_TGZ}" \
    bun -e '
      const e = process.env;
      const feed = {
        version: e.ATYPE_VERSION,
        notes: e.ATYPE_NOTES,
        pub_date: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
        platforms: {
          "darwin-aarch64": { signature: e.ATYPE_SIGNATURE, url: e.ATYPE_URL },
        },
      };
      await Bun.write("latest.json", JSON.stringify(feed, null, 2) + "\n");
    '
  UPDATER=yes
fi

echo
echo "Packaged in $(pwd):"
echo "  $ZIP"
if [ "$UPDATER" = yes ]; then
  echo "  $UPDATER_TGZ"
  echo "  $UPDATER_TGZ.sig"
  echo "  latest.json  (url: releases/download/v${VERSION}/${UPDATER_TGZ})"
else
  echo "WARNING: no updater key found, so the updater bundle and latest.json were NOT made." >&2
  echo "         Installed copies of Atype will not see this release in the app." >&2
fi
if [ "$NOTARIZED" = no ]; then
  echo "WARNING: Atype.app is not notarized (see the notes at the top of this script)." >&2
fi
