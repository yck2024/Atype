//! Prompts and dictionary shared with the iPhone through iCloud Drive.
//!
//! `atype-shared.json` lives in the second-brain folder (iCloud Drive /
//! service-db/Atype by default) and has the same shape as the iPhone's
//! `SharedConfig` (apps/ios/AtypeCore). The newest `updated_at` wins:
//! - [`sync`] (startup, when a dictation starts and is processed, before a
//!   Mac style change, when the settings page loads) applies a file newer than
//!   the last sync, or creates the file from the local state when it does not
//!   exist yet;
//! - [`push`] (after any local prompt or dictionary change) writes the local
//!   state with a fresh timestamp.
//!
//! Secrets (API keys) are never written here.

use super::config::{self, AtypeConfig};
use super::dictionary::{self, DictEntry};
use crate::settings::{get_settings, write_settings, AppSettings, LLMPrompt};
use chrono::{DateTime, SecondsFormat, Utc};
use log::{info, warn};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

pub const FILE_NAME: &str = "atype-shared.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedPrompt {
    pub id: String,
    pub name: String,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedConfig {
    pub version: u32,
    pub updated_at: Option<String>,
    pub prompts: Vec<SharedPrompt>,
    pub command_prompt_id: String,
    pub dictionary: Vec<DictEntry>,
    pub profile: String,
}

impl Default for SharedConfig {
    fn default() -> Self {
        Self {
            version: 1,
            updated_at: None,
            prompts: Vec::new(),
            command_prompt_id: super::prompts::SMART_ID.to_string(),
            dictionary: Vec::new(),
            profile: String::new(),
        }
    }
}

fn parse(ts: Option<&str>) -> Option<DateTime<Utc>> {
    ts.and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Utc))
}

fn file_path(app: &AppHandle, cfg: &AtypeConfig) -> Option<PathBuf> {
    config::brain_dir(app, cfg).map(|d| d.join(FILE_NAME))
}

/// The local state as a shared config (no timestamp). The command prompt is
/// the shared choice, not this Mac's Shift+F2 selection.
pub fn from_local(settings: &AppSettings, cfg: &AtypeConfig) -> SharedConfig {
    SharedConfig {
        prompts: settings
            .post_process_prompts
            .iter()
            .map(|p| SharedPrompt {
                id: p.id.clone(),
                name: p.name.clone(),
                prompt: p.prompt.clone(),
            })
            .collect(),
        command_prompt_id: cfg
            .shared_command_prompt_id
            .as_ref()
            .or(settings.post_process_selected_prompt_id.as_ref())
            .filter(|id| settings.post_process_prompts.iter().any(|p| &p.id == *id))
            .or_else(|| settings.post_process_prompts.first().map(|p| &p.id))
            .cloned()
            .unwrap_or_else(|| super::prompts::SMART_ID.to_string()),
        dictionary: cfg.dictionary.clone(),
        profile: cfg.profile.clone(),
        ..SharedConfig::default()
    }
}

/// Apply a shared config onto the local state. Built-in prompts missing from
/// the file are added back. The Mac's selection follows the file only when the
/// shared command prompt changed or the selected prompt is gone; an unknown
/// command prompt falls back to 萬用口令.
pub fn apply(shared: &SharedConfig, settings: &mut AppSettings, cfg: &mut AtypeConfig) {
    if !shared.prompts.is_empty() {
        settings.post_process_prompts = shared
            .prompts
            .iter()
            .map(|p| LLMPrompt {
                id: p.id.clone(),
                name: p.name.clone(),
                prompt: p.prompt.clone(),
            })
            .collect();
    }
    super::prompts::add_missing(&mut settings.post_process_prompts);
    let exists = |id: &str| settings.post_process_prompts.iter().any(|p| p.id == id);
    let changed = cfg.shared_command_prompt_id.as_ref() != Some(&shared.command_prompt_id);
    let selected_gone = !settings
        .post_process_selected_prompt_id
        .as_deref()
        .is_some_and(exists);
    if changed || selected_gone {
        let id = if exists(&shared.command_prompt_id) {
            shared.command_prompt_id.clone()
        } else {
            super::prompts::SMART_ID.to_string()
        };
        settings.post_process_selected_prompt_id = Some(id);
    }
    cfg.shared_command_prompt_id = Some(shared.command_prompt_id.clone());
    cfg.dictionary = dictionary::sanitize(shared.dictionary.clone());
    cfg.profile = shared.profile.clone();
}

fn read(path: &Path) -> io::Result<Option<SharedConfig>> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The settings page picked a command prompt: share it with the iPhone.
pub fn choose(app: &AppHandle, id: &str) {
    match config::update(app, |cfg| {
        cfg.shared_command_prompt_id = Some(id.to_string())
    }) {
        Ok(()) => push(app),
        Err(e) => warn!("{e}"),
    }
}

/// Write the local state to the shared file and remember the timestamp.
pub fn push(app: &AppHandle) {
    crate::tray::update_tray_menu(app);
    let snapshot = config::load(app);
    let Some(path) = file_path(app, &snapshot) else {
        return;
    };
    // Write in place (not temp file + rename): iCloud Drive reliably picks up
    // an in-place change, while a renamed-over file did not reach the iPhone.
    publish(app, &snapshot, &path, |path, text| {
        std::fs::write(path, text)
    });
}

fn create_new(path: &Path, text: String) -> io::Result<()> {
    std::fs::File::create_new(path)?.write_all(text.as_bytes())
}

fn publish(
    app: &AppHandle,
    snapshot: &AtypeConfig,
    path: &Path,
    write: impl FnOnce(&Path, String) -> io::Result<()>,
) {
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut shared = from_local(&get_settings(app), snapshot);
    shared.updated_at = Some(now.clone());
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(text) = serde_json::to_string_pretty(&shared) else {
        return;
    };
    if let Err(e) = write(path, text + "\n") {
        warn!("Atype shared: could not write {}: {}", path.display(), e);
        return;
    }
    if let Err(e) = config::update(app, |cfg| {
        if cfg.brain_dir == snapshot.brain_dir
            && cfg.shared_synced_at == snapshot.shared_synced_at
            && cfg.shared_command_prompt_id == snapshot.shared_command_prompt_id
        {
            cfg.shared_synced_at = Some(now);
            cfg.shared_command_prompt_id = Some(shared.command_prompt_id);
        }
    }) {
        warn!("{e}");
    }
}

/// Pull a newer shared file, or create it when missing. Returns whether the
/// local state changed.
pub fn sync(app: &AppHandle) -> bool {
    let snapshot = config::load(app);
    let (Some(local), Some(path)) = (config::path(app), file_path(app, &snapshot)) else {
        return false;
    };
    let selection_changed = match pull(
        &local,
        &path,
        snapshot.brain_dir.as_deref(),
        read,
        || get_settings(app),
        |settings| write_settings(app, settings),
    ) {
        Ok(Pull::Applied(changed)) => changed,
        Ok(Pull::Missing) => {
            publish(app, &snapshot, &path, create_new);
            return false;
        }
        Ok(Pull::Unchanged) => return false,
        Err(e) => {
            warn!("{e}");
            return false;
        }
    };
    if selection_changed {
        let _ = app.emit(
            "settings-changed",
            serde_json::json!({ "setting": "post_process_selected_prompt_id" }),
        );
    }
    crate::tray::update_tray_menu(app);
    info!(
        "Atype shared: applied {} from {}",
        FILE_NAME,
        path.display()
    );
    true
}

enum Pull {
    Missing,
    Unchanged,
    Applied(bool),
}

fn pull(
    local: &Path,
    path: &Path,
    brain_dir: Option<&str>,
    read_shared: impl FnOnce(&Path) -> io::Result<Option<SharedConfig>>,
    load_settings: impl FnOnce() -> AppSettings,
    save_settings: impl FnOnce(AppSettings),
) -> Result<Pull, String> {
    let Some(shared) =
        read_shared(path).map_err(|e| format!("Atype shared: {}: {e}", path.display()))?
    else {
        return Ok(Pull::Missing);
    };
    let theirs = parse(shared.updated_at.as_deref());
    config::update_path(local, |cfg| {
        let ours = parse(cfg.shared_synced_at.as_deref());
        if cfg.brain_dir.as_deref() != brain_dir || theirs.is_none() || theirs <= ours {
            return Pull::Unchanged;
        }
        let mut settings = load_settings();
        let selected = settings.post_process_selected_prompt_id.clone();
        apply(&shared, &mut settings, cfg);
        let selection_changed = settings.post_process_selected_prompt_id != selected;
        save_settings(settings);
        cfg.shared_synced_at = shared.updated_at;
        Pull::Applied(selection_changed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_preview_toggle_can_save_during_a_shared_pull() {
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let local = dir.path().join(config::FILE_NAME);
        let remote = dir.path().join(FILE_NAME);
        let shared = SharedConfig {
            updated_at: Some("2026-12-15T00:00:00Z".into()),
            profile: "從 iPhone 同步".into(),
            dictionary: vec![DictEntry {
                term: "iCloud".into(),
                aliases: vec![],
            }],
            ..SharedConfig::default()
        };
        std::fs::write(&remote, serde_json::to_vec(&shared).unwrap()).unwrap();
        std::thread::scope(|scope| {
            let (start, started) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let local = &local;
            let remote = &remote;
            let syncing = scope.spawn(move || {
                pull(
                    local,
                    remote,
                    None,
                    |path| {
                        start.send(()).unwrap();
                        released.recv().unwrap();
                        read(path)
                    },
                    crate::settings::get_default_settings,
                    |_| {},
                )
            });
            started.recv().unwrap();
            let (saved, done) = mpsc::channel();
            scope.spawn(move || {
                saved
                    .send(config::update_path(local, |cfg| cfg.live_preview = false))
                    .unwrap()
            });
            let result = done.recv_timeout(Duration::from_secs(2));
            release.send(()).unwrap();
            result.unwrap().unwrap();
            assert!(matches!(syncing.join().unwrap().unwrap(), Pull::Applied(_)));
        });
        let saved: AtypeConfig = serde_json::from_slice(&std::fs::read(&local).unwrap()).unwrap();
        assert!(!saved.live_preview);
        assert_eq!(saved.profile, shared.profile);
        assert_eq!(saved.dictionary, shared.dictionary);
    }

    #[test]
    fn a_shared_file_that_arrives_after_the_missing_check_is_kept() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let local = dir.path().join(config::FILE_NAME);
        let remote = dir.path().join(FILE_NAME);
        let pulled = pull(
            &local,
            &remote,
            None,
            read,
            crate::settings::get_default_settings,
            |_| {},
        );
        assert!(matches!(pulled, Ok(Pull::Missing)));

        std::fs::write(&remote, "from the iPhone").unwrap();
        assert!(create_new(&remote, "from this Mac".into()).is_err());
        assert_eq!(std::fs::read_to_string(&remote).unwrap(), "from the iPhone");
    }

    #[test]
    fn local_round_trips_through_shared() {
        let mut settings = crate::settings::get_default_settings();
        let mut cfg = AtypeConfig::default();
        cfg.dictionary = vec![DictEntry {
            term: "iCloud".into(),
            aliases: vec!["iclo".into()],
        }];
        settings.post_process_prompts[0].prompt = "edited ${output}".into();
        let shared = from_local(&settings, &cfg);

        let mut s2 = crate::settings::get_default_settings();
        let mut c2 = AtypeConfig::default();
        apply(&shared, &mut s2, &mut c2);
        assert_eq!(s2.post_process_prompts[0].prompt, "edited ${output}");
        assert_eq!(c2.dictionary, cfg.dictionary);
        assert_eq!(
            s2.post_process_selected_prompt_id.as_deref(),
            Some(super::super::prompts::SMART_ID)
        );
    }

    fn synced_on_smart() -> (AppSettings, AtypeConfig, SharedConfig) {
        let mut settings = crate::settings::get_default_settings();
        super::super::prompts::add_missing(&mut settings.post_process_prompts);
        settings.post_process_selected_prompt_id = Some(super::super::prompts::SMART_ID.into());
        let mut cfg = AtypeConfig::default();
        let shared = from_local(&settings, &cfg);
        apply(&shared, &mut settings, &mut cfg);
        (settings, cfg, shared)
    }

    #[test]
    fn an_iphone_edit_keeps_the_macs_rotated_style() {
        use super::super::prompts::EMAIL_ID;
        let (mut settings, mut cfg, mut shared) = synced_on_smart();
        crate::atype::style::select_on_this_mac(&mut settings, &mut cfg, EMAIL_ID);

        shared.profile = "edited on the iPhone".into();
        apply(&shared, &mut settings, &mut cfg);
        assert_eq!(
            settings.post_process_selected_prompt_id.as_deref(),
            Some(EMAIL_ID)
        );
        assert_eq!(cfg.profile, "edited on the iPhone");

        // A new choice on the iPhone still arrives.
        shared.command_prompt_id = "default_improve_transcriptions".into();
        apply(&shared, &mut settings, &mut cfg);
        assert_eq!(
            settings.post_process_selected_prompt_id.as_deref(),
            Some("default_improve_transcriptions")
        );
        assert_eq!(
            cfg.shared_command_prompt_id.as_deref(),
            Some("default_improve_transcriptions")
        );
    }

    #[test]
    fn a_mac_push_does_not_send_the_rotated_style() {
        use super::super::prompts::{EMAIL_ID, SMART_ID};
        let (mut settings, mut cfg, _) = synced_on_smart();
        crate::atype::style::select_on_this_mac(&mut settings, &mut cfg, EMAIL_ID);
        assert_eq!(from_local(&settings, &cfg).command_prompt_id, SMART_ID);

        // Before the first sync the pre-rotation choice is remembered.
        let mut fresh = AtypeConfig::default();
        settings.post_process_selected_prompt_id = Some(SMART_ID.into());
        crate::atype::style::select_on_this_mac(&mut settings, &mut fresh, EMAIL_ID);
        assert_eq!(from_local(&settings, &fresh).command_prompt_id, SMART_ID);
    }

    #[test]
    fn reads_the_iphone_format() {
        // What AtypeCore's SharedConfig writes (sorted keys, ISO-8601 date).
        let json = r#"{"command_prompt_id":"atype_email","dictionary":[{"aliases":[],"term":"程式碼"}],
            "prompts":[{"id":"atype_email","name":"正式信件","prompt":"x ${output}"}],
            "updated_at":"2026-10-07T10:07:00Z","version":1}"#;
        let shared: SharedConfig = serde_json::from_str(json).unwrap();
        let mut s = crate::settings::get_default_settings();
        let mut c = AtypeConfig::default();
        apply(&shared, &mut s, &mut c);
        assert_eq!(
            s.post_process_selected_prompt_id.as_deref(),
            Some("atype_email")
        );
        // Missing built-ins come back.
        assert_eq!(
            s.post_process_prompts.len(),
            super::super::prompts::presets().len()
        );
        assert_eq!(c.dictionary[0].term, "程式碼");
        assert!(parse(shared.updated_at.as_deref()).is_some());
    }
}
