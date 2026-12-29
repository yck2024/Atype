//! Atype's own settings, kept in a separate `atype.json` next to Handy's
//! settings store so Handy's `AppSettings` struct never has to change.
//! The file is created with defaults on first use; edit it by hand or through
//! the Atype settings page (`atype::commands`).

use log::warn;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::AppHandle;

pub const FILE_NAME: &str = "atype.json";

static CONFIG_LOCK: Mutex<()> = Mutex::new(());

/// Default second-brain folder inside iCloud Drive, next to the other
/// services' data in `service-db`.
pub const DEFAULT_ICLOUD_BRAIN: &str = "service-db/Atype";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Type)]
#[serde(default)]
pub struct AtypeConfig {
    /// Run the deterministic Chinese layer (OpenCC s2twp gate, full-width
    /// punctuation, pangu spacing) on every result.
    pub zh_post_enabled: bool,
    /// Time budget for the LLM. When it is exceeded the deterministic result
    /// of the raw transcription is pasted instead of waiting. A fallback model
    /// changes this (see `atype::fallback`).
    pub llm_timeout_ms: u64,
    /// The main hotkey also runs the LLM cleanup (adds 1-2 s). Off by default:
    /// the main hotkey pastes the local result at once and the command
    /// hotkey is the AI one.
    pub llm_on_main_hotkey: bool,
    /// Append every transcription to the second-brain folder.
    pub brain_enabled: bool,
    /// Second-brain folder. `None` = iCloud Drive/service-db/Atype on macOS
    /// when iCloud Drive exists, otherwise `<app data>/brain`. `~/` is expanded.
    pub brain_dir: Option<String>,
    /// Which one-time Atype defaults have been applied to Handy's settings
    /// (see `atype::defaults`). Managed by the app; leave it alone.
    pub defaults_version: u32,
    /// Personal dictionary (see `atype::dictionary`).
    pub dictionary: Vec<super::dictionary::DictEntry>,
    /// Time budget for the command hotkey; writing a whole email takes longer
    /// than cleaning up a sentence.
    pub command_timeout_ms: u64,
    /// About the user (signature, title, company…), appended to every prompt
    /// as <about_me>. Shared with the iPhone.
    pub profile: String,
    /// `updated_at` of the shared file (atype-shared.json) last applied or
    /// written. Managed by the app.
    pub shared_synced_at: Option<String>,
    /// The `command_prompt_id` of the shared file, kept apart from this Mac's
    /// selection, which Shift+F2 changes. Managed by the app.
    pub shared_command_prompt_id: Option<String>,
    /// Prompt ids Shift+F2 steps through, in order (at most
    /// `style::MAX_ROTATION`). Mac only; not shared with the iPhone. Edited
    /// with `set_style_rotation`, not `set_atype_config`.
    pub style_rotation: Vec<String>,
    /// While recording, show the words recognised so far on the Live
    /// recording card, for models that do not stream (see
    /// `atype::live_preview`). Mac only. Edited with `set_live_preview`, not
    /// `set_atype_config`.
    pub live_preview: bool,
    /// Remove spoken fillers (嗯、呃), filler-only clauses (那個，) and
    /// stutters (我我我) from Chinese transcriptions, locally, before the LLM
    /// (see `zh_post::strip_fillers`).
    pub filler_removal: bool,
    /// An F2 sentence with at most this many letters (Chinese characters and
    /// digits included) pastes the local result without waiting for the LLM,
    /// when the style only cleans up. 0 = always use the LLM.
    pub short_skip_chars: u32,
    /// Each app remembers its last AI style (see `atype::app_style`).
    pub app_style_memory: bool,
    /// The remembered styles, most recent first. Managed by the app.
    pub app_styles: Vec<super::app_style::AppStyle>,
    /// Second provider and model for the LLM step, tried when the selected
    /// one fails (see `atype::fallback`). `None` = off. Mac only. Edited with
    /// `set_llm_fallback`, not `set_atype_config`.
    pub llm_fallback: Option<super::fallback::LlmFallback>,
    /// The fallback's own API keys, one per provider; the main model never
    /// uses them. A provider without one here uses its saved key. Mac only.
    /// Edited with `set_llm_fallback_api_key`, not `set_atype_config`.
    pub llm_fallback_api_keys: crate::settings::SecretMap,
    /// The fallback's own addresses, one per provider with an editable one
    /// (CLI Proxy, Custom). A provider without one here uses its saved
    /// address. With one, its saved key is not sent there. Mac only. Edited
    /// with `set_llm_fallback_base_url`, not `set_atype_config`.
    pub llm_fallback_base_urls: std::collections::HashMap<String, String>,
    /// Seconds to wait for the main model when a fallback is set, on both
    /// hotkeys and whatever their time budget. `None` = automatic (see
    /// `atype::fallback`); so is anything but a number. A number is kept to
    /// 2 to 30.
    /// Mac only. Edited with `set_llm_main_wait`, not `set_atype_config`.
    #[serde(deserialize_with = "super::fallback::main_wait_or_automatic")]
    pub llm_main_wait_secs: Option<u32>,
    /// What a main model that is too slow leads to when a fallback is set:
    /// `false` (also for anything but `true`) = the fallback answers that
    /// dictation only; `true` = it is asked first until the user switches back,
    /// Atype restarts or the day changes (see `atype::fallback`). Mac only.
    /// Edited with `set_llm_timeout_stays_on_fallback`, not `set_atype_config`.
    #[serde(deserialize_with = "super::fallback::bool_or_off")]
    pub llm_timeout_stays_on_fallback: bool,
    /// The user's own request parameters for the main model, by provider (see
    /// `atype::request_fields`). Mac only. Edited with
    /// `set_llm_request_fields`, not `set_atype_config`.
    pub llm_request_fields: super::request_fields::FieldsByProvider,
    /// The same for the fallback; it does not take the main model's.
    pub llm_fallback_request_fields: super::request_fields::FieldsByProvider,
}

impl Default for AtypeConfig {
    fn default() -> Self {
        Self {
            zh_post_enabled: true,
            llm_timeout_ms: 2500,
            llm_on_main_hotkey: false,
            brain_enabled: true,
            brain_dir: None,
            defaults_version: 0,
            dictionary: Vec::new(),
            command_timeout_ms: 12_000,
            profile: String::new(),
            shared_synced_at: None,
            shared_command_prompt_id: None,
            style_rotation: super::style::default_rotation(),
            live_preview: true,
            filler_removal: true,
            short_skip_chars: 6,
            app_style_memory: true,
            app_styles: Vec::new(),
            llm_fallback: None,
            llm_fallback_api_keys: Default::default(),
            llm_fallback_base_urls: Default::default(),
            llm_main_wait_secs: None,
            llm_timeout_stays_on_fallback: false,
            llm_request_fields: Default::default(),
            llm_fallback_request_fields: Default::default(),
        }
    }
}

pub fn path(app: &AppHandle) -> Option<PathBuf> {
    crate::portable::app_data_dir(app)
        .ok()
        .map(|dir| dir.join(FILE_NAME))
}

/// Load `atype.json`, writing the defaults when it does not exist yet. Never
/// fails: a broken file logs a warning and falls back to defaults.
pub fn load(app: &AppHandle) -> AtypeConfig {
    let Some(path) = path(app) else {
        return AtypeConfig::default();
    };
    let _lock = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_path(&path)
}

pub fn update<T>(app: &AppHandle, edit: impl FnOnce(&mut AtypeConfig) -> T) -> Result<T, String> {
    let path = path(app).ok_or_else(|| "Atype: could not resolve settings path".to_string())?;
    update_path(&path, edit)
}

pub(super) fn update_path<T>(
    path: &Path,
    edit: impl FnOnce(&mut AtypeConfig) -> T,
) -> Result<T, String> {
    let _lock = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let describe = |e: io::Error| format!("Atype: {}: {e}", path.display());
    let old = read_path(path).map_err(describe)?;
    let mut new = old.clone().unwrap_or_default();
    let result = edit(&mut new);
    if old.as_ref() != Some(&new) {
        save_path(path, &new).map_err(describe)?;
    }
    Ok(result)
}

fn read_path(path: &Path) -> io::Result<Option<AtypeConfig>> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn load_path(path: &Path) -> AtypeConfig {
    match read_path(path) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => {
            let cfg = AtypeConfig::default();
            if let Err(e) = save_path(path, &cfg) {
                warn!("Atype: could not write {}: {}", path.display(), e);
            }
            cfg
        }
        Err(e) => {
            warn!(
                "Atype: could not read {}, using defaults: {}",
                path.display(),
                e
            );
            AtypeConfig::default()
        }
    }
}

fn save_path(path: &Path, cfg: &AtypeConfig) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Settings path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(temp.as_file_mut(), cfg).map_err(io::Error::other)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(p)
}

/// Where the second brain writes. See [`AtypeConfig::brain_dir`].
pub fn brain_dir(app: &AppHandle, cfg: &AtypeConfig) -> Option<PathBuf> {
    if let Some(dir) = cfg.brain_dir.as_deref().filter(|d| !d.trim().is_empty()) {
        return Some(expand_home(dir));
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let icloud = PathBuf::from(home).join("Library/Mobile Documents/com~apple~CloudDocs");
            if icloud.is_dir() {
                return Some(icloud.join(DEFAULT_ICLOUD_BRAIN));
            }
        }
    }
    crate::portable::app_data_dir(app)
        .ok()
        .map(|dir| dir.join("brain"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_unknown_fields_are_ignored() {
        let cfg: AtypeConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, AtypeConfig::default());
        let cfg: AtypeConfig =
            serde_json::from_str(r#"{"llm_timeout_ms": 1000, "future_field": 1}"#).unwrap();
        assert_eq!(cfg.llm_timeout_ms, 1000);
        assert!(cfg.zh_post_enabled);
    }

    #[test]
    fn live_preview_write_reports_failure_without_overwriting_unreadable_settings() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let path = dir.path().join(FILE_NAME);
        let contents = b"{\"profile\":\"keep me\",";
        std::fs::write(&path, contents).unwrap();
        assert!(update_path(&path, |cfg| cfg.live_preview = false).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), contents);
    }

    #[test]
    fn reading_live_preview_tells_an_old_file_from_an_unreadable_one() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let path = dir.path().join(FILE_NAME);
        let read = || update_path(&path, |cfg| cfg.live_preview);

        std::fs::write(&path, r#"{"zh_post_enabled":true}"#).unwrap();
        assert_eq!(read(), Ok(true));
        std::fs::write(
            &path,
            r#"{"live_preview":false,"command_timeout_ms":"slow"}"#,
        )
        .unwrap();
        assert!(read().is_err());
    }

    #[test]
    fn home_is_expanded() {
        std::env::set_var("HOME", "/tmp/atype-home");
        assert_eq!(
            expand_home("~/Notes/brain"),
            PathBuf::from("/tmp/atype-home/Notes/brain")
        );
        assert_eq!(expand_home("/abs/path"), PathBuf::from("/abs/path"));
    }
}
