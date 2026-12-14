//! Atype's own settings, kept in a separate `atype.json` next to Handy's
//! settings store so Handy's `AppSettings` struct never has to change.
//! The file is created with defaults on first use; edit it by hand or through
//! the Atype settings page (`atype::commands`).

use log::warn;
use serde::{Deserialize, Serialize};
use specta::Type;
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
    /// of the raw transcription is pasted instead of waiting.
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

pub fn update<T>(app: &AppHandle, edit: impl FnOnce(&mut AtypeConfig) -> T) -> T {
    match path(app) {
        Some(path) => update_path(&path, edit),
        None => edit(&mut AtypeConfig::default()),
    }
}

fn update_path<T>(path: &Path, edit: impl FnOnce(&mut AtypeConfig) -> T) -> T {
    let _lock = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let old = load_path(path);
    let mut new = old.clone();
    let result = edit(&mut new);
    if new != old {
        save_path(path, &new);
    }
    result
}

fn load_path(path: &Path) -> AtypeConfig {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            warn!(
                "Atype: {} is not valid, using defaults: {}",
                path.display(),
                e
            );
            AtypeConfig::default()
        }),
        Err(_) => {
            let cfg = AtypeConfig::default();
            save_path(path, &cfg);
            cfg
        }
    }
}

fn save_path(path: &Path, cfg: &AtypeConfig) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_string_pretty(cfg) {
        Ok(text) => {
            if let Err(e) = std::fs::write(path, text + "\n") {
                warn!("Atype: could not write {}: {}", path.display(), e);
            }
        }
        Err(e) => warn!("Atype: could not serialize config: {}", e),
    }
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
    fn live_preview_and_shared_settings_do_not_overwrite_each_other() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let path = dir.path().join(FILE_NAME);
        std::thread::scope(|scope| {
            let (entered, started) = std::sync::mpsc::channel();
            let (proceed, other_started) = std::sync::mpsc::channel();
            let first_path = &path;
            scope.spawn(move || {
                update_path(first_path, |cfg| {
                    cfg.live_preview = false;
                    entered.send(()).unwrap();
                    other_started.recv().unwrap();
                });
            });
            started.recv().unwrap();
            let path = &path;
            scope.spawn(move || {
                proceed.send(()).unwrap();
                update_path(path, |cfg| {
                    cfg.profile = "從 iPhone 同步".into();
                    cfg.dictionary = vec![super::super::dictionary::DictEntry {
                        term: "iCloud".into(),
                        aliases: Vec::new(),
                    }];
                });
            });
        });
        let saved = load_path(&path);
        assert!(!saved.live_preview);
        assert_eq!(saved.profile, "從 iPhone 同步");
        assert_eq!(saved.dictionary[0].term, "iCloud");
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
