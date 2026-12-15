//! AI style rotation: Shift+F2 steps the command hotkey's prompt through a
//! short list the user picks on the 後處理 page (at most [`MAX_ROTATION`]).
//!
//! The "current style" is Handy's `post_process_selected_prompt_id`, the same
//! setting the prompt picker changes. A rotation press only changes it on this
//! Mac: the choice shared with the iPhone is remembered apart from it
//! ([`AtypeConfig::shared_command_prompt_id`]). The choice stays until the
//! next press. A press while an F2 (AI command) session records also moves
//! that session's style, and the rewrite uses the style showing when the
//! recording ends ([`super::SessionStyle`]). Presses during an F1 recording
//! or while a session processes are ignored. With AI post-processing off
//! there is no rotation. With per-app memory on, a press steps on from the
//! style the app in front remembers and is remembered for that app
//! ([`super::app_style`]).
//!
//! Hooks into Handy code (each a one-line call):
//! - `actions::ACTION_MAP` → [`CycleStyleAction`] for the `cycle_ai_style` binding
//! - `lib.rs` tray menu events → [`select`] for `ai_style:<id>` items
//! - `tray::build_menu` → [`menu_entries`]

use super::config::{self, AtypeConfig};
use super::prompts::{EMAIL_ID, SMART_ID};
use crate::settings::{get_settings, write_settings, AppSettings, LLMPrompt};
use log::{debug, info, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Emitter};

/// Binding id of the rotation shortcut (default Shift+F2 on macOS).
pub const BINDING_ID: &str = "cycle_ai_style";

/// Most styles the rotation holds.
pub const MAX_ROTATION: usize = 5;

/// Tray menu item ids are `ai_style:<prompt id>`.
pub const MENU_PREFIX: &str = "ai_style:";

/// Whether `binding_id` is only registered while AI post-processing is on.
pub fn needs_post_processing(binding_id: &str) -> bool {
    binding_id == "transcribe_with_post_process" || binding_id == BINDING_ID
}

/// The starting rotation for new and existing users: 萬用口令 → 正式信件／回信.
pub fn default_rotation() -> Vec<String> {
    vec![SMART_ID.to_string(), EMAIL_ID.to_string()]
}

/// A style as the overlay and the menu show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StyleInfo {
    pub id: String,
    pub name: String,
    /// 1-based place in the rotation; 0 when the style is not in it.
    pub position: u32,
    /// Number of usable styles in the rotation.
    pub total: u32,
}

/// The rotation's usable entries, in order: ids of prompts that still exist
/// (a prompt deleted here or by an iPhone sync is skipped), without
/// duplicates, at most [`MAX_ROTATION`].
pub fn live(rotation: &[String], prompts: &[LLMPrompt]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in rotation {
        if out.len() == MAX_ROTATION {
            break;
        }
        if !out.contains(id) && prompts.iter().any(|p| &p.id == id) {
            out.push(id.clone());
        }
    }
    out
}

/// How `id` shows in the overlay and menu. `None` if no such prompt exists.
pub fn info(rotation: &[String], prompts: &[LLMPrompt], id: &str) -> Option<StyleInfo> {
    let prompt = prompts.iter().find(|p| p.id == id)?;
    let live = live(rotation, prompts);
    let position = live.iter().position(|r| r == id).map_or(0, |i| i + 1);
    Some(StyleInfo {
        id: prompt.id.clone(),
        name: prompt.name.clone(),
        position: position as u32,
        total: live.len() as u32,
    })
}

/// The style one press moves to from `current`: the next usable entry,
/// wrapping around, or the first one when `current` is not in the rotation.
/// `None` only when no entry of the rotation exists any more, so a press
/// never lands on an empty style.
pub fn next(
    rotation: &[String],
    prompts: &[LLMPrompt],
    current: Option<&str>,
) -> Option<StyleInfo> {
    let live = live(rotation, prompts);
    let at = current.and_then(|c| live.iter().position(|r| r == c));
    let id = match at {
        Some(i) => &live[(i + 1) % live.len()],
        None => live.first()?,
    };
    info(rotation, prompts, id)
}

/// Clean a rotation coming from the settings page: known prompts only, no
/// duplicates, at most [`MAX_ROTATION`], and never empty.
pub fn sanitize(ids: &[String], prompts: &[LLMPrompt]) -> Result<Vec<String>, String> {
    let out = live(ids, prompts);
    if out.is_empty() {
        return Err("The AI style rotation needs at least one prompt".to_string());
    }
    Ok(out)
}

/// The menu bar's 「AI 風格」 list: the rotation, plus the current style on
/// top when it is not in the rotation, each with whether it is checked.
pub fn menu_entries(
    rotation: &[String],
    prompts: &[LLMPrompt],
    current: Option<&str>,
) -> Vec<(String, String, bool)> {
    let mut ids = live(rotation, prompts);
    if let Some(c) = current {
        if !ids.iter().any(|id| id == c) && prompts.iter().any(|p| p.id == c) {
            ids.insert(0, c.to_string());
        }
    }
    ids.into_iter()
        .filter_map(|id| {
            let name = prompts.iter().find(|p| p.id == id)?.name.clone();
            let checked = current == Some(id.as_str());
            Some((id, name, checked))
        })
        .collect()
}

/// The style the command hotkey uses right now.
pub fn current(app: &AppHandle) -> Option<StyleInfo> {
    let settings = get_settings(app);
    let cfg = config::load(app);
    let id = settings.post_process_selected_prompt_id.as_deref()?;
    info(&cfg.style_rotation, &settings.post_process_prompts, id)
}

/// Tell the settings window and the menu bar that the current style changed.
fn changed(app: &AppHandle) {
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({ "setting": "post_process_selected_prompt_id" }),
    );
    crate::tray::update_tray_menu(app);
}

/// Change this Mac's selection, first remembering the shared choice if no
/// sync has recorded it yet.
pub(super) fn select_on_this_mac(settings: &mut AppSettings, cfg: &mut AtypeConfig, id: &str) {
    if cfg.shared_command_prompt_id.is_none() {
        cfg.shared_command_prompt_id = settings.post_process_selected_prompt_id.clone();
    }
    settings.post_process_selected_prompt_id = Some(id.to_string());
}

/// Make `id` the current style on this Mac only (no iPhone push).
pub(super) fn set_current(app: &AppHandle, id: &str) -> bool {
    let mut settings = get_settings(app);
    if !settings.post_process_prompts.iter().any(|p| p.id == id) {
        warn!("Atype style: prompt '{id}' does not exist");
        return false;
    }
    if settings.post_process_selected_prompt_id.as_deref() != Some(id) {
        if let Err(e) = config::update(app, |cfg| select_on_this_mac(&mut settings, cfg, id)) {
            warn!("{e}");
            return false;
        }
        write_settings(app, settings);
    }
    changed(app);
    true
}

/// One Shift+F2 press: move to the next style and show the badge. While an
/// F2 session records, the press moves that session's style too; during an
/// F1 recording or while a session processes it is ignored.
pub fn cycle(app: &AppHandle) {
    if crate::tray::is_busy(app) {
        cycle_while_recording(app);
        return;
    }
    super::shared::sync(app);
    let settings = get_settings(app);
    if !settings.post_process_enabled {
        return;
    }
    let cfg: AtypeConfig = config::load(app);
    // Step on from the style the app in front remembers, if any.
    let front = super::app_style::front_app_id();
    let from = super::app_style::remembered(&cfg, front.as_deref(), &settings.post_process_prompts)
        .or(settings.post_process_selected_prompt_id.as_deref());
    let Some(step) = next(&cfg.style_rotation, &settings.post_process_prompts, from) else {
        warn!("Atype style: no prompt of the rotation exists; nothing to switch to");
        return;
    };
    if set_current(app, &step.id) {
        if let Some(front) = front.as_deref() {
            super::app_style::remember_for_app(app, front, &step.id);
        }
        info!(
            "Atype style: {} ({}/{})",
            step.name, step.position, step.total
        );
        crate::overlay::show_style_badge(app, &step);
    }
}

/// A press while a session runs. Only an F2 session that is still recording
/// takes it: the next style becomes the session's style (the rewrite uses
/// it) and this Mac's selection (it stays for the next session), and the
/// recording card shows it. The recording itself is not touched.
fn cycle_while_recording(app: &AppHandle) {
    let settings = get_settings(app);
    if !settings.post_process_enabled {
        return;
    }
    let cfg: AtypeConfig = config::load(app);
    let stepped = super::with_recording_command_session(|session| {
        let step = next(
            &cfg.style_rotation,
            &settings.post_process_prompts,
            session.prompt(),
        )?;
        session.step(&step.id);
        Some(step)
    });
    match stepped {
        None => debug!("Atype style: rotation press ignored; no F2 session is recording"),
        Some(None) => warn!("Atype style: no prompt of the rotation exists; nothing to switch to"),
        Some(Some(step)) => {
            set_current(app, &step.id);
            info!(
                "Atype style: {} ({}/{}) for the recording session",
                step.name, step.position, step.total
            );
            crate::overlay::show_style_in_session(app, &step);
        }
    }
}

/// A click on a style in the menu bar's 「AI 風格」 list.
pub fn select(app: &AppHandle, id: &str) {
    if !crate::tray::is_busy(app) {
        super::shared::sync(app);
        set_current(app, id);
    }
    // The click already toggled the native check mark.
    crate::tray::rebuild_menu(app);
}

/// The settings page saved a new rotation (already sanitized).
pub fn rotation_saved(app: &AppHandle) {
    crate::tray::update_tray_menu(app);
}

/// The `cycle_ai_style` binding: a press steps the rotation, a release does
/// nothing.
pub struct CycleStyleAction;

impl crate::actions::ShortcutAction for CycleStyleAction {
    fn start(&self, app: &AppHandle, _binding_id: &str, _shortcut_str: &str) {
        cycle(app);
    }

    fn stop(&self, _app: &AppHandle, _binding_id: &str, _shortcut_str: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(id: &str, name: &str) -> LLMPrompt {
        LLMPrompt {
            id: id.into(),
            name: name.into(),
            prompt: "<transcript>${output}</transcript>".into(),
        }
    }

    fn prompts() -> Vec<LLMPrompt> {
        vec![
            prompt("default_improve_transcriptions", "整理口語"),
            prompt(SMART_ID, "萬用口令"),
            prompt(EMAIL_ID, "正式信件／回信"),
            prompt("atype_chat_reply", "訊息回覆"),
            prompt("atype_english", "翻成英文"),
            prompt("prompt_1", "我的風格"),
            prompt("prompt_2", "另一個"),
        ]
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn default_rotation_is_smart_then_email() {
        assert_eq!(default_rotation(), ids(&[SMART_ID, EMAIL_ID]));
        assert_eq!(AtypeConfig::default().style_rotation, default_rotation());
    }

    #[test]
    fn next_steps_and_wraps() {
        let p = prompts();
        let r = default_rotation();
        let step = next(&r, &p, Some(SMART_ID)).unwrap();
        assert_eq!(
            step,
            StyleInfo {
                id: EMAIL_ID.into(),
                name: "正式信件／回信".into(),
                position: 2,
                total: 2,
            }
        );
        let step = next(&r, &p, Some(EMAIL_ID)).unwrap();
        assert_eq!((step.id.as_str(), step.position), (SMART_ID, 1));
    }

    #[test]
    fn next_starts_at_the_first_entry_from_outside_the_rotation() {
        let p = prompts();
        let r = default_rotation();
        for current in [None, Some("default_improve_transcriptions"), Some("gone")] {
            assert_eq!(next(&r, &p, current).unwrap().id, SMART_ID);
        }
    }

    #[test]
    fn deleted_prompts_are_skipped_and_never_selected() {
        let mut p = prompts();
        p.retain(|x| x.id != EMAIL_ID);
        let r = ids(&[SMART_ID, EMAIL_ID, "prompt_1"]);
        assert_eq!(live(&r, &p), ids(&[SMART_ID, "prompt_1"]));
        let step = next(&r, &p, Some(SMART_ID)).unwrap();
        assert_eq!(
            (step.id.as_str(), step.position, step.total),
            ("prompt_1", 2, 2)
        );
        assert_eq!(next(&r, &p, Some("prompt_1")).unwrap().id, SMART_ID);
        // Every entry gone: no step at all, so the style is never empty.
        assert_eq!(next(&ids(&[EMAIL_ID, "gone"]), &p, Some(SMART_ID)), None);
        assert_eq!(next(&[], &p, None), None);
    }

    #[test]
    fn a_single_entry_rotation_stays_put() {
        let p = prompts();
        let step = next(&ids(&["prompt_1"]), &p, Some("prompt_1")).unwrap();
        assert_eq!(
            (step.id.as_str(), step.position, step.total),
            ("prompt_1", 1, 1)
        );
    }

    #[test]
    fn rotation_is_capped_and_deduplicated() {
        let p = prompts();
        let r = ids(&[
            SMART_ID,
            SMART_ID,
            EMAIL_ID,
            "atype_chat_reply",
            "atype_english",
            "prompt_1",
            "prompt_2",
        ]);
        let got = live(&r, &p);
        assert_eq!(got.len(), MAX_ROTATION);
        assert_eq!(
            got,
            ids(&[
                SMART_ID,
                EMAIL_ID,
                "atype_chat_reply",
                "atype_english",
                "prompt_1"
            ])
        );
        // The sixth distinct entry is unreachable.
        let mut current = Some(SMART_ID.to_string());
        for _ in 0..12 {
            let step = next(&r, &p, current.as_deref()).unwrap();
            assert_ne!(step.id, "prompt_2");
            current = Some(step.id);
        }
    }

    #[test]
    fn sanitize_refuses_an_empty_rotation() {
        let p = prompts();
        assert!(sanitize(&[], &p).is_err());
        assert!(sanitize(&ids(&["gone"]), &p).is_err());
        assert_eq!(
            sanitize(&ids(&["prompt_1", "gone", "prompt_1", SMART_ID]), &p).unwrap(),
            ids(&["prompt_1", SMART_ID])
        );
    }

    #[test]
    fn info_reports_styles_outside_the_rotation_with_position_zero() {
        let p = prompts();
        let got = info(&default_rotation(), &p, "atype_english").unwrap();
        assert_eq!(
            (got.name.as_str(), got.position, got.total),
            ("翻成英文", 0, 2)
        );
        assert_eq!(info(&default_rotation(), &p, "gone"), None);
    }

    #[test]
    fn menu_lists_the_rotation_and_checks_the_current_style() {
        let p = prompts();
        let r = default_rotation();
        assert_eq!(
            menu_entries(&r, &p, Some(EMAIL_ID)),
            vec![
                (SMART_ID.to_string(), "萬用口令".to_string(), false),
                (EMAIL_ID.to_string(), "正式信件／回信".to_string(), true),
            ]
        );
        // A current style outside the rotation is listed first, checked.
        let entries = menu_entries(&r, &p, Some("prompt_1"));
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0], ("prompt_1".into(), "我的風格".into(), true));
        assert!(entries[1..].iter().all(|(_, _, checked)| !checked));
    }
}
