//! Tauri commands behind the Atype settings page ("個人化").
//!
//! Everything reads and writes `atype.json` through [`super::config`] and the
//! second-brain JSONL file written by [`super::brain`]; Handy's own settings
//! store is not touched.

use super::attempts::{self, LlmPatterns, Role};
use super::config::{self, AtypeConfig};
use super::fallback::LlmFallback;
use super::request_fields::{self, Example, Problem};
use crate::managers::history::HistoryManager;
use crate::settings::{AppSettings, RecordingRetentionPeriod};
use chrono::{DateTime, Datelike, Local};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::sync::Arc;
use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

/// Bounds for the LLM time budget accepted from the settings page.
pub const LLM_TIMEOUT_MIN_MS: u64 = 500;
pub const LLM_TIMEOUT_MAX_MS: u64 = 10_000;
pub const COMMAND_TIMEOUT_MAX_MS: u64 = 30_000;
/// Largest short-sentence limit accepted from the settings page.
pub const SHORT_SKIP_MAX_CHARS: u32 = 20;

/// [`AtypeConfig`] plus the folder the second brain actually writes to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Type)]
pub struct AtypeConfigView {
    pub zh_post_enabled: bool,
    pub llm_timeout_ms: u64,
    pub llm_on_main_hotkey: bool,
    pub brain_enabled: bool,
    pub brain_dir: Option<String>,
    pub defaults_version: u32,
    pub dictionary: Vec<super::dictionary::DictEntry>,
    pub profile: String,
    pub command_timeout_ms: u64,
    pub filler_removal: bool,
    pub short_skip_chars: u32,
    pub app_style_memory: bool,
    /// Number of apps with a remembered style.
    pub app_styles_count: u32,
    /// `brain_dir` after defaults and `~/` expansion (empty if unknown).
    pub resolved_brain_dir: String,
}

/// Dictation totals from the second-brain `atype.jsonl`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Type)]
pub struct AtypeStats {
    pub today_chars: u64,
    pub today_entries: u64,
    pub week_chars: u64,
    pub week_entries: u64,
    pub total_chars: u64,
    pub total_entries: u64,
}

/// The History page's numbers for the current main model.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct LlmPatternsView {
    pub patterns: LlmPatterns,
    /// The history keeps no entries, so only the numbers stay.
    pub history_off: bool,
}

#[tauri::command]
#[specta::specta]
pub async fn get_llm_patterns(
    app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
    days: u32,
) -> Result<LlmPatternsView, String> {
    let settings = crate::settings::get_settings(&app);
    let (provider, model) = attempts::selected_model(&settings);
    let patterns = history_manager
        .llm_patterns(&provider, &model, days)
        .map_err(|e| e.to_string())?;
    Ok(LlmPatternsView {
        patterns,
        history_off: settings.history_limit == 0
            && settings.recording_retention_period == RecordingRetentionPeriod::PreserveLimit,
    })
}

fn view(app: &AppHandle, cfg: AtypeConfig) -> AtypeConfigView {
    let resolved = config::brain_dir(app, &cfg)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    AtypeConfigView {
        zh_post_enabled: cfg.zh_post_enabled,
        llm_timeout_ms: cfg.llm_timeout_ms,
        llm_on_main_hotkey: cfg.llm_on_main_hotkey,
        brain_enabled: cfg.brain_enabled,
        brain_dir: cfg.brain_dir,
        defaults_version: cfg.defaults_version,
        dictionary: cfg.dictionary,
        profile: cfg.profile,
        command_timeout_ms: cfg.command_timeout_ms,
        filler_removal: cfg.filler_removal,
        short_skip_chars: cfg.short_skip_chars,
        app_style_memory: cfg.app_style_memory,
        app_styles_count: cfg.app_styles.len() as u32,
        resolved_brain_dir: resolved,
    }
}

/// Clean up a config coming from the UI. `defaults_version` is managed by the
/// app, so the stored value always wins over whatever the client sent.
fn sanitize(mut incoming: AtypeConfig, stored: &AtypeConfig) -> AtypeConfig {
    incoming.llm_timeout_ms = incoming
        .llm_timeout_ms
        .clamp(LLM_TIMEOUT_MIN_MS, LLM_TIMEOUT_MAX_MS);
    incoming.brain_dir = incoming
        .brain_dir
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty());
    incoming.defaults_version = stored.defaults_version;
    incoming.shared_synced_at = stored.shared_synced_at.clone();
    incoming.shared_command_prompt_id = stored.shared_command_prompt_id.clone();
    incoming.style_rotation = stored.style_rotation.clone();
    incoming.live_preview = stored.live_preview;
    incoming.app_styles = stored.app_styles.clone();
    incoming.llm_fallback = stored.llm_fallback.clone();
    incoming.llm_fallback_api_keys = stored.llm_fallback_api_keys.clone();
    incoming.llm_fallback_base_urls = stored.llm_fallback_base_urls.clone();
    incoming.llm_main_wait_secs = stored.llm_main_wait_secs;
    incoming.llm_timeout_stays_on_fallback = stored.llm_timeout_stays_on_fallback;
    incoming.llm_request_fields = stored.llm_request_fields.clone();
    incoming.llm_fallback_request_fields = stored.llm_fallback_request_fields.clone();
    incoming.short_skip_chars = incoming.short_skip_chars.min(SHORT_SKIP_MAX_CHARS);
    incoming.dictionary = super::dictionary::sanitize(incoming.dictionary);
    incoming.command_timeout_ms = incoming
        .command_timeout_ms
        .clamp(LLM_TIMEOUT_MIN_MS, COMMAND_TIMEOUT_MAX_MS);
    incoming
}

#[tauri::command]
#[specta::specta]
pub fn get_atype_config(app: AppHandle) -> Result<AtypeConfigView, String> {
    super::shared::sync(&app);
    Ok(view(&app, config::load(&app)))
}

#[tauri::command]
#[specta::specta]
pub fn set_atype_config(app: AppHandle, config: AtypeConfig) -> Result<AtypeConfigView, String> {
    let (dictionary_changed, brain_moved) = config::update(&app, |stored| {
        let cfg = sanitize(config, stored);
        let dictionary_changed =
            cfg.dictionary != stored.dictionary || cfg.profile != stored.profile;
        let brain_moved = cfg.brain_dir != stored.brain_dir;
        *stored = cfg;
        (dictionary_changed, brain_moved)
    })?;
    if brain_moved {
        // A different folder may already hold a newer shared file.
        super::shared::sync(&app);
    } else if dictionary_changed {
        super::shared::push(&app);
    }
    Ok(view(&app, config::load(&app)))
}

/// Save a new dictionary and send it to the iPhone.
fn save_dictionary(
    app: &AppHandle,
    edit: impl FnOnce(
        &[super::dictionary::DictEntry],
    ) -> Result<Vec<super::dictionary::DictEntry>, String>,
) -> Result<AtypeConfigView, String> {
    let changed = config::update(app, |cfg| -> Result<bool, String> {
        let next = edit(&cfg.dictionary)?;
        let changed = next != cfg.dictionary;
        cfg.dictionary = next;
        Ok(changed)
    })??;
    if changed {
        super::shared::push(app);
    }
    Ok(view(app, config::load(app)))
}

/// Write the dictionary to `path` as CSV (see `dictionary::to_csv`).
/// Returns the number of terms written.
#[tauri::command]
#[specta::specta]
pub fn export_dictionary_csv(app: AppHandle, path: String) -> Result<u32, String> {
    let entries = config::load(&app).dictionary;
    std::fs::write(&path, super::dictionary::to_csv(&entries))
        .map_err(|e| format!("Failed to write {path}: {e}"))?;
    Ok(entries.len() as u32)
}

/// What an import added, and the settings after it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Type)]
pub struct DictImportView {
    pub added: super::dictionary::MergeCount,
    pub config: AtypeConfigView,
}

/// Merge the CSV file at `path` into the dictionary: new terms are added,
/// known terms get the aliases they lack; nothing is removed.
#[tauri::command]
#[specta::specta]
pub fn import_dictionary_csv(app: AppHandle, path: String) -> Result<DictImportView, String> {
    let text = std::fs::read_to_string(&path).map_err(|e| format!("Failed to read {path}: {e}"))?;
    let incoming = super::dictionary::from_csv(&text)?;
    let mut added = super::dictionary::MergeCount::default();
    let config = save_dictionary(&app, |existing| {
        let (merged, count) = super::dictionary::merge(existing, incoming);
        added = count;
        Ok(merged)
    })?;
    Ok(DictImportView { added, config })
}

/// The history page's 「標記聽錯」: `heard` was a mishearing of `term`.
#[tauri::command]
#[specta::specta]
pub fn add_misheard_term(
    app: AppHandle,
    term: String,
    heard: String,
) -> Result<AtypeConfigView, String> {
    save_dictionary(&app, |existing| {
        super::dictionary::add_misheard(existing, &term, &heard)
    })
}

/// The Shift+F2 rotation as the settings page edits it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Type)]
pub struct StyleRotationView {
    /// Usable prompt ids, in order (deleted prompts left out).
    pub ids: Vec<String>,
    pub max: u32,
}

fn rotation_view(app: &AppHandle) -> StyleRotationView {
    let prompts = crate::settings::get_settings(app).post_process_prompts;
    StyleRotationView {
        ids: super::style::live(&config::load(app).style_rotation, &prompts),
        max: super::style::MAX_ROTATION as u32,
    }
}

#[tauri::command]
#[specta::specta]
pub fn get_style_rotation(app: AppHandle) -> Result<StyleRotationView, String> {
    Ok(rotation_view(&app))
}

/// Save the Shift+F2 rotation: known prompts only, no duplicates, 1 to
/// `MAX_ROTATION` entries. Mac only; not pushed to the iPhone.
#[tauri::command]
#[specta::specta]
pub fn set_style_rotation(app: AppHandle, ids: Vec<String>) -> Result<StyleRotationView, String> {
    let prompts = crate::settings::get_settings(&app).post_process_prompts;
    let rotation = super::style::sanitize(&ids, &prompts)?;
    config::update(&app, |cfg| cfg.style_rotation = rotation)?;
    super::style::rotation_saved(&app);
    Ok(rotation_view(&app))
}

/// Whether the Live recording card shows the words while recording.
#[tauri::command]
#[specta::specta]
pub fn get_live_preview(app: AppHandle) -> Result<bool, String> {
    config::update(&app, |cfg| cfg.live_preview)
}

#[tauri::command]
#[specta::specta]
pub fn set_live_preview(app: AppHandle, enabled: bool) -> Result<bool, String> {
    config::update(&app, |cfg| cfg.live_preview = enabled)?;
    Ok(enabled)
}

/// The fallback for the LLM step; `None` when it is off.
#[tauri::command]
#[specta::specta]
pub fn get_llm_fallback(app: AppHandle) -> Result<Option<LlmFallback>, String> {
    config::update(&app, |cfg| cfg.llm_fallback.clone())
}

/// Save the fallback for the LLM step (`None` turns it off). It stays unused
/// until its model is filled in.
#[tauri::command]
#[specta::specta]
pub fn set_llm_fallback(
    app: AppHandle,
    fallback: Option<LlmFallback>,
) -> Result<Option<LlmFallback>, String> {
    let fallback = fallback
        .map(|f| f.checked(&crate::settings::get_settings(&app)))
        .transpose()?;
    config::update(&app, |cfg| cfg.llm_fallback = fallback.clone())?;
    // A new choice starts with the main model first.
    super::fallback::switch_to_main(&app);
    Ok(fallback)
}

/// Seconds to wait for the main model; `None` = automatic.
#[tauri::command]
#[specta::specta]
pub fn get_llm_main_wait(app: AppHandle) -> Result<Option<u32>, String> {
    config::update(&app, |cfg| cfg.llm_main_wait_secs)
}

/// Save the seconds to wait for the main model (`None` = automatic), brought
/// into [`super::fallback::MAIN_WAIT_SECS`].
#[tauri::command]
#[specta::specta]
pub fn set_llm_main_wait(app: AppHandle, seconds: Option<u32>) -> Result<Option<u32>, String> {
    let seconds = seconds.map(super::fallback::clamp_main_wait);
    config::update(&app, |cfg| cfg.llm_main_wait_secs = seconds)?;
    // The fallback was put first under the old wait.
    super::fallback::switch_to_main(&app);
    Ok(seconds)
}

/// Whether a main model that is too slow puts the fallback first.
#[tauri::command]
#[specta::specta]
pub fn get_llm_timeout_stays_on_fallback(app: AppHandle) -> Result<bool, String> {
    config::update(&app, |cfg| cfg.llm_timeout_stays_on_fallback)
}

#[tauri::command]
#[specta::specta]
pub fn set_llm_timeout_stays_on_fallback(app: AppHandle, stays: bool) -> Result<bool, String> {
    config::update(&app, |cfg| cfg.llm_timeout_stays_on_fallback = stays)?;
    // The fallback was put first under the old choice.
    super::fallback::switch_to_main(&app);
    Ok(stays)
}

/// The fallback's own API key for `provider_id`; empty when it has none.
#[tauri::command]
#[specta::specta]
pub fn get_llm_fallback_api_key(app: AppHandle, provider_id: String) -> Result<String, String> {
    config::update(&app, |cfg| {
        cfg.llm_fallback_api_keys
            .get(&provider_id)
            .cloned()
            .unwrap_or_default()
    })
}

/// Save the fallback's own API key for `provider_id`; empty removes it, so the
/// provider's saved key is used again.
#[tauri::command]
#[specta::specta]
pub fn set_llm_fallback_api_key(
    app: AppHandle,
    provider_id: String,
    api_key: String,
) -> Result<String, String> {
    // The same providers as `set_llm_fallback` accepts.
    let provider_id = LlmFallback {
        provider_id,
        model: String::new(),
    }
    .checked(&crate::settings::get_settings(&app))?
    .provider_id;
    let api_key = api_key.trim().to_string();
    config::update(&app, |cfg| {
        if api_key.is_empty() {
            cfg.llm_fallback_api_keys.remove(&provider_id);
        } else {
            cfg.llm_fallback_api_keys
                .insert(provider_id, api_key.clone());
        }
    })?;
    super::fallback::switch_to_main(&app);
    Ok(api_key)
}

/// The fallback's own address for `provider_id`; empty when it has none.
#[tauri::command]
#[specta::specta]
pub fn get_llm_fallback_base_url(app: AppHandle, provider_id: String) -> Result<String, String> {
    config::update(&app, |cfg| {
        cfg.llm_fallback_base_urls
            .get(&provider_id)
            .cloned()
            .unwrap_or_default()
    })
}

/// Save the fallback's own address for `provider_id`; empty removes it, so the
/// provider's saved address is used again.
#[tauri::command]
#[specta::specta]
pub fn set_llm_fallback_base_url(
    app: AppHandle,
    provider_id: String,
    base_url: String,
) -> Result<String, String> {
    let editable = crate::settings::get_settings(&app)
        .post_process_provider(&provider_id)
        .is_some_and(super::fallback::address_editable);
    if !editable {
        return Err(format!(
            "Provider '{provider_id}' does not allow editing the base URL"
        ));
    }
    let base_url = base_url.trim().to_string();
    config::update(&app, |cfg| {
        if base_url.is_empty() {
            cfg.llm_fallback_base_urls.remove(&provider_id);
        } else {
            cfg.llm_fallback_base_urls
                .insert(provider_id, base_url.clone());
        }
    })?;
    super::fallback::switch_to_main(&app);
    Ok(base_url)
}

/// The request parameters of one model, as the field under it shows them. No
/// `Debug`: it holds the field's content.
#[derive(Clone, Serialize, Deserialize, Type)]
pub struct RequestFieldsView {
    /// As typed.
    pub text: String,
    /// What is sent: the last usable text.
    pub used: Option<String>,
    /// Why `text` is not used.
    pub problem: Option<Problem>,
    pub key_warning: bool,
    pub examples: Vec<Example>,
}

fn fields_view(
    settings: &AppSettings,
    cfg: &AtypeConfig,
    role: Role,
    provider_id: &str,
) -> RequestFieldsView {
    let mut settings = settings.clone();
    let (saved, model) = match role {
        Role::Main => (
            cfg.llm_request_fields.get(provider_id),
            settings.post_process_models.get(provider_id).cloned(),
        ),
        Role::Fallback => {
            super::fallback::use_own_endpoint(&mut settings, cfg, provider_id);
            (
                cfg.llm_fallback_request_fields.get(provider_id),
                cfg.llm_fallback.as_ref().map(|f| f.model.clone()),
            )
        }
    };
    let examples = settings
        .post_process_provider(provider_id)
        .map(|p| request_fields::examples(p, &model.unwrap_or_default()))
        .unwrap_or_default();
    RequestFieldsView {
        problem: request_fields::parse(&saved.text).err(),
        key_warning: request_fields::looks_like_key(&saved.text),
        text: saved.text,
        used: saved.used,
        examples,
    }
}

#[tauri::command]
#[specta::specta]
pub fn get_llm_request_fields(
    app: AppHandle,
    role: Role,
    provider_id: String,
) -> Result<RequestFieldsView, String> {
    let settings = crate::settings::get_settings(&app);
    Ok(fields_view(
        &settings,
        &config::load(&app),
        role,
        &provider_id,
    ))
}

/// Keep the request parameters typed for a model, usable or not; only usable
/// text is ever sent.
#[tauri::command]
#[specta::specta]
pub fn set_llm_request_fields(
    app: AppHandle,
    role: Role,
    provider_id: String,
    text: String,
) -> Result<RequestFieldsView, String> {
    let settings = crate::settings::get_settings(&app);
    if settings.post_process_provider(&provider_id).is_none() {
        return Err(format!("Provider '{provider_id}' not found"));
    }
    let changed = config::update(&app, |cfg| {
        let fields = match role {
            Role::Main => &mut cfg.llm_request_fields,
            Role::Fallback => &mut cfg.llm_fallback_request_fields,
        };
        fields.save(&provider_id, &text)
    })?;
    // The fallback may have been put first because of the old parameters.
    if changed {
        super::fallback::switch_to_main(&app);
    }
    Ok(fields_view(
        &settings,
        &config::load(&app),
        role,
        &provider_id,
    ))
}

/// The models `provider_id` offers the fallback, asked at its own address and
/// with its own key, as far as it has them.
#[tauri::command]
#[specta::specta]
pub async fn fetch_llm_fallback_models(
    app: AppHandle,
    provider_id: String,
) -> Result<Vec<String>, String> {
    let settings = crate::settings::get_settings(&app);
    fallback_models(settings, &config::load(&app), &provider_id).await
}

pub(super) async fn fallback_models(
    mut settings: AppSettings,
    cfg: &AtypeConfig,
    provider_id: &str,
) -> Result<Vec<String>, String> {
    super::fallback::use_own_endpoint(&mut settings, cfg, provider_id);
    let key = settings.post_process_api_keys.get(provider_id).cloned();
    crate::shortcut::fetch_models_for(&settings, provider_id)
        .await
        // An endpoint may quote the key it refused.
        .map_err(|error| match key.filter(|key| !key.is_empty()) {
            Some(key) => error.replace(&key, "[REDACTED]"),
            None => error,
        })
}

/// Ask the main model first again (floating window).
#[tauri::command]
#[specta::specta]
pub fn switch_to_main_llm(app: AppHandle) {
    super::fallback::switch_to_main(&app);
}

/// Open the second-brain folder in Finder, creating it first if needed.
#[tauri::command]
#[specta::specta]
pub fn open_brain_dir(app: AppHandle) -> Result<(), String> {
    let cfg = config::load(&app);
    let dir = config::brain_dir(&app, &cfg)
        .ok_or_else(|| "Could not resolve the second-brain folder".to_string())?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create {}: {}", dir.display(), e))?;
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<String>)
        .map_err(|e| format!("Failed to open {}: {}", dir.display(), e))
}

#[tauri::command]
#[specta::specta]
pub fn get_atype_stats(app: AppHandle) -> Result<AtypeStats, String> {
    let cfg = config::load(&app);
    let Some(dir) = config::brain_dir(&app, &cfg) else {
        return Ok(AtypeStats::default());
    };
    let file = match std::fs::File::open(dir.join("atype.jsonl")) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(AtypeStats::default()),
        Err(e) => return Err(format!("Failed to read atype.jsonl: {}", e)),
    };
    let lines = BufReader::new(file).lines().map_while(Result::ok);
    Ok(aggregate(lines, Local::now()))
}

/// Run the dictionary, the filler rules and the deterministic Chinese layer
/// on `text` (the "試試看" box), the same local steps a dictation gets
/// without the LLM.
#[tauri::command]
#[specta::specta]
pub fn atype_polish(app: AppHandle, text: String) -> String {
    local_polish(
        &text,
        &config::load(&app),
        &crate::settings::get_settings(&app).selected_language,
    )
}

fn local_polish(text: &str, cfg: &AtypeConfig, selected_language: &str) -> String {
    super::zh_post::polish_for(
        &super::local_text(text, cfg, selected_language),
        selected_language,
    )
}

fn count_chars(text: &str) -> u64 {
    text.chars().filter(|c| !c.is_whitespace()).count() as u64
}

/// Totals over the brain JSONL lines. Each dictation appends one `added`
/// line and possibly `updated` lines later (retry, LLM result): an entry is
/// counted once, with the text of its latest line. `updated` lines without a
/// matching `added` line are ignored, as are malformed lines.
///
/// Entries are keyed by `(id, timestamp)` so that history ids reused after a
/// database reset still count as separate dictations (an `updated` line keeps
/// the original entry's timestamp).
fn aggregate(lines: impl Iterator<Item = String>, now: DateTime<Local>) -> AtypeStats {
    let mut entries: HashMap<(i64, i64), (DateTime<Local>, u64)> = HashMap::new();
    for line in lines {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let (Some(event), Some(id), Some(ts), Some(text)) = (
            v.get("event").and_then(|e| e.as_str()),
            v.get("id").and_then(|i| i.as_i64()),
            v.get("ts").and_then(|t| t.as_str()),
            v.get("text").and_then(|t| t.as_str()),
        ) else {
            continue;
        };
        let Ok(when) = DateTime::parse_from_rfc3339(ts) else {
            continue;
        };
        let when = when.with_timezone(&Local);
        let key = (id, when.timestamp());
        match event {
            "added" => {
                entries.insert(key, (when, count_chars(text)));
            }
            "updated" => {
                if let Some(slot) = entries.get_mut(&key) {
                    *slot = (when, count_chars(text));
                }
            }
            _ => {}
        }
    }

    let today = now.date_naive();
    let this_week = today.iso_week();
    let mut stats = AtypeStats::default();
    for (when, chars) in entries.values() {
        let day = when.date_naive();
        stats.total_entries += 1;
        stats.total_chars += chars;
        if day.iso_week() == this_week {
            stats.week_entries += 1;
            stats.week_chars += chars;
        }
        if day == today {
            stats.today_entries += 1;
            stats.today_chars += chars;
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atype::request_fields::ExampleId;
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, min, 0).single().unwrap()
    }

    fn line(event: &str, id: i64, when: DateTime<Local>, text: &str) -> String {
        serde_json::json!({
            "ts": when.to_rfc3339(),
            "event": event,
            "id": id,
            "text": text,
            "raw": text,
            "polished": false,
            "audio": "a.wav",
        })
        .to_string()
    }

    fn run(lines: Vec<String>, now: DateTime<Local>) -> AtypeStats {
        aggregate(lines.into_iter(), now)
    }

    // 2026-10-07 is a Wednesday; its week starts Monday 2026-10-05.
    fn now() -> DateTime<Local> {
        at(2026, 10, 7, 15, 0)
    }

    #[test]
    fn empty_input_is_all_zeros() {
        assert_eq!(run(vec![], now()), AtypeStats::default());
    }

    #[test]
    fn today_and_week_boundaries() {
        let lines = vec![
            line("added", 1, at(2026, 10, 7, 0, 5), "今天一"), // today, 3 chars
            line("added", 2, at(2026, 10, 7, 23, 50), "hi you"), // today, 5 chars
            line("added", 3, at(2026, 10, 6, 23, 59), "昨天"), // Tue, this week
            line("added", 4, at(2026, 10, 5, 0, 1), "週一"),   // Mon, this week
            line("added", 5, at(2026, 10, 4, 23, 59), "上週日"), // Sun, last week
            line("added", 6, at(2025, 10, 7, 12, 0), "去年同日"), // a year ago
        ];
        let s = run(lines, now());
        assert_eq!((s.today_entries, s.today_chars), (2, 3 + 5));
        assert_eq!((s.week_entries, s.week_chars), (4, 3 + 5 + 2 + 2));
        assert_eq!((s.total_entries, s.total_chars), (6, 3 + 5 + 2 + 2 + 3 + 4));
    }

    #[test]
    fn week_starting_monday_spans_a_year_boundary() {
        // Thu 2026-01-01; the ISO week began Mon 2025-12-29.
        let now = at(2026, 1, 1, 9, 0);
        let lines = vec![
            line("added", 1, at(2025, 12, 29, 8, 0), "一二"),
            line("added", 2, at(2025, 12, 28, 8, 0), "三四"),
        ];
        let s = run(lines, now);
        assert_eq!((s.week_entries, s.week_chars), (1, 2));
        assert_eq!(s.today_entries, 0);
        assert_eq!(s.total_entries, 2);
    }

    #[test]
    fn updated_overwrites_added_without_a_new_entry() {
        let when = at(2026, 10, 7, 10, 0);
        let lines = vec![
            line("added", 9, when, "呃 我想說"),
            line("updated", 9, when, "我想說一下"),
            // An update for an entry never added is ignored.
            line("updated", 10, when, "孤兒"),
        ];
        let s = run(lines, now());
        assert_eq!((s.today_entries, s.today_chars), (1, 5));
        assert_eq!((s.total_entries, s.total_chars), (1, 5));
    }

    #[test]
    fn reused_id_with_a_different_timestamp_is_a_separate_entry() {
        let lines = vec![
            line("added", 1, at(2026, 9, 1, 10, 0), "舊的"),
            line("added", 1, at(2026, 10, 7, 10, 0), "新的"),
        ];
        let s = run(lines, now());
        assert_eq!(s.total_entries, 2);
        assert_eq!(s.today_entries, 1);
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let lines = vec![
            String::new(),
            "not json".to_string(),
            "{\"event\":\"added\"}".to_string(),
            r#"{"event":"added","id":1,"ts":"yesterday","text":"x"}"#.to_string(),
            r#"{"event":"added","id":"2","ts":"2026-10-07T10:00:00+08:00","text":"x"}"#.to_string(),
            line("deleted", 3, at(2026, 10, 7, 10, 0), "x"),
            line("added", 4, at(2026, 10, 7, 11, 0), "好 的"),
        ];
        let s = run(lines, now());
        assert_eq!((s.total_entries, s.total_chars), (1, 2));
        assert_eq!((s.today_entries, s.today_chars), (1, 2));
    }

    #[test]
    fn sanitize_clamps_trims_and_keeps_stored_defaults_version() {
        let stored = AtypeConfig {
            defaults_version: 1,
            ..AtypeConfig::default()
        };
        let incoming = AtypeConfig {
            llm_timeout_ms: 50_000,
            brain_dir: Some("   ".into()),
            defaults_version: 99,
            ..AtypeConfig::default()
        };
        let cfg = sanitize(incoming, &stored);
        assert_eq!(cfg.llm_timeout_ms, LLM_TIMEOUT_MAX_MS);
        assert_eq!(cfg.brain_dir, None);
        assert_eq!(cfg.defaults_version, 1);

        let incoming = AtypeConfig {
            llm_timeout_ms: 10,
            brain_dir: Some(" ~/Notes/brain ".into()),
            ..AtypeConfig::default()
        };
        let cfg = sanitize(incoming, &stored);
        assert_eq!(cfg.llm_timeout_ms, LLM_TIMEOUT_MIN_MS);
        assert_eq!(cfg.brain_dir.as_deref(), Some("~/Notes/brain"));
    }

    #[test]
    fn sanitize_keeps_the_stored_llm_fallback() {
        // The 個人化 page does not send it; it saves through set_llm_fallback.
        let stored = AtypeConfig {
            llm_fallback: Some(LlmFallback {
                provider_id: "cliproxy".to_string(),
                model: "small".to_string(),
            }),
            ..AtypeConfig::default()
        };
        let cfg = sanitize(AtypeConfig::default(), &stored);
        assert_eq!(cfg.llm_fallback, stored.llm_fallback);
    }

    #[test]
    fn sanitize_keeps_the_stored_main_wait() {
        let stored = AtypeConfig {
            llm_main_wait_secs: Some(8),
            ..AtypeConfig::default()
        };
        let cfg = sanitize(AtypeConfig::default(), &stored);
        assert_eq!(cfg.llm_main_wait_secs, Some(8));
    }

    #[test]
    fn sanitize_keeps_the_stored_llm_fallback_endpoints() {
        let mut stored = AtypeConfig::default();
        stored
            .llm_fallback_api_keys
            .insert("cliproxy".to_string(), "fallback-key".to_string());
        stored
            .llm_fallback_base_urls
            .insert("cliproxy".to_string(), "http://127.0.0.1:9/v1".to_string());
        let cfg = sanitize(AtypeConfig::default(), &stored);
        assert_eq!(cfg.llm_fallback_api_keys, stored.llm_fallback_api_keys);
        assert_eq!(cfg.llm_fallback_base_urls, stored.llm_fallback_base_urls);
    }

    #[test]
    fn sanitize_keeps_the_stored_request_fields() {
        let mut stored = AtypeConfig::default();
        stored.llm_request_fields.save("gemini", r#"{"a": 1}"#);
        stored
            .llm_fallback_request_fields
            .save("gemini", r#"{"b": 2}"#);
        let cfg = sanitize(AtypeConfig::default(), &stored);
        assert_eq!(cfg.llm_request_fields, stored.llm_request_fields);
        assert_eq!(
            cfg.llm_fallback_request_fields,
            stored.llm_fallback_request_fields
        );
    }

    #[test]
    fn each_role_sees_its_own_fields_and_the_examples_for_its_address() {
        let settings = AppSettings::default();
        let mut cfg = AtypeConfig::default();
        cfg.llm_request_fields.save("custom", r#"{"a": 1}"#);
        cfg.llm_request_fields.save("custom", r#"{"a": "#);
        cfg.llm_fallback_request_fields
            .save("custom", r#"{"api_key": "x"}"#);
        cfg.llm_fallback_base_urls
            .insert("custom".to_string(), "https://api.deepseek.com".to_string());

        let main = fields_view(&settings, &cfg, Role::Main, "custom");
        assert_eq!(main.text, r#"{"a": "#);
        assert_eq!(main.used.as_deref(), Some(r#"{"a": 1}"#));
        assert!(matches!(main.problem, Some(Problem::Syntax { .. })));
        assert!(!main.key_warning);
        let ids = |view: &RequestFieldsView| view.examples.iter().map(|e| e.id).collect::<Vec<_>>();
        assert!(ids(&main).contains(&ExampleId::NoThinkingVllm));

        let backup = fields_view(&settings, &cfg, Role::Fallback, "custom");
        assert_eq!(backup.problem, None);
        assert!(backup.key_warning);
        assert_eq!(
            ids(&backup),
            [ExampleId::NoThinking, ExampleId::AnswerLimit]
        );
    }

    #[test]
    fn sanitize_keeps_the_stored_live_preview() {
        // The settings page sends the whole config; the live preview toggle
        // lives elsewhere and saves through set_live_preview.
        let stored = AtypeConfig {
            live_preview: false,
            ..AtypeConfig::default()
        };
        let cfg = sanitize(AtypeConfig::default(), &stored);
        assert!(!cfg.live_preview);
    }

    #[test]
    fn sanitize_keeps_remembered_app_styles_and_caps_the_short_limit() {
        let mut stored = AtypeConfig::default();
        super::super::app_style::remember(&mut stored.app_styles, "com.apple.mail", "atype_email");
        let incoming = AtypeConfig {
            short_skip_chars: 999,
            ..AtypeConfig::default()
        };
        let cfg = sanitize(incoming, &stored);
        assert_eq!(cfg.app_styles, stored.app_styles);
        assert_eq!(cfg.short_skip_chars, SHORT_SKIP_MAX_CHARS);
    }

    #[test]
    fn live_preview_defaults_on_for_existing_files() {
        let cfg: AtypeConfig = serde_json::from_str(r#"{"zh_post_enabled": true}"#).unwrap();
        assert!(cfg.live_preview);
    }

    #[test]
    fn polish_command_wraps_zh_post() {
        let cfg = AtypeConfig::default();
        assert_eq!(
            local_polish("我们明天下午3:30开会,地点在Costco旁边.", &cfg, "auto"),
            "我們明天下午 3:30 開會，地點在 Costco 旁邊。"
        );
        let cfg = AtypeConfig {
            dictionary: vec![super::super::dictionary::DictEntry {
                term: "iCloud".into(),
                aliases: vec!["iclo".into()],
            }],
            ..AtypeConfig::default()
        };
        assert_eq!(
            local_polish("嗯，存在iclo上", &cfg, "auto"),
            "存在 iCloud 上"
        );
    }
}
