//! Each app remembers its last AI style.
//!
//! When an F2 (AI command) session ends, the style it used is remembered for
//! the app that was in front when it started (where the text is pasted). The
//! next F2 session in that app starts from that style, and a Shift+F2 press
//! steps on from it. A Shift+F2 press outside a recording is remembered for
//! the app in front too. Apps with nothing remembered use the current style
//! as before.
//!
//! Only the front app's bundle id is read (`NSWorkspace.frontmostApplication`,
//! no permission needed), never any text from it. `atype.json` keeps the
//! bundle id and the style id, nothing else ([`AppStyle`]).
//!
//! Hooks (inside Atype's own code): [`super::begin_session`] →
//! [`use_for_app`], [`super::end_recording`] → [`remember_for_app`],
//! [`super::style::cycle`] → [`remembered`] and [`remember_for_app`].

use super::config::{self, AtypeConfig};
use crate::settings::LLMPrompt;
use log::{debug, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::AppHandle;

/// Most apps remembered; the least recently used one is forgotten first.
pub const MAX_APPS: usize = 50;

/// Atype's own bundle id: its settings window is never a paste target.
const OWN_BUNDLE_ID: &str = "com.atype.mac";

/// One app's remembered style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AppStyle {
    /// Bundle id, e.g. `com.tinyspeck.slackmacgap`.
    pub app: String,
    /// Prompt id of the style last used there.
    pub style: String,
}

/// Bundle id of the app in front, if it is not Atype itself.
pub fn front_app_id() -> Option<String> {
    let id = frontmost_bundle_id()?;
    (id != OWN_BUNDLE_ID && !id.trim().is_empty()).then_some(id)
}

#[cfg(target_os = "macos")]
fn frontmost_bundle_id() -> Option<String> {
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    let app = workspace.frontmostApplication()?;
    Some(app.bundleIdentifier()?.to_string())
}

#[cfg(not(target_os = "macos"))]
fn frontmost_bundle_id() -> Option<String> {
    None
}

/// The style remembered for `app_id`, if memory is on and that prompt still
/// exists.
pub fn remembered<'a>(
    cfg: &'a AtypeConfig,
    app_id: Option<&str>,
    prompts: &[LLMPrompt],
) -> Option<&'a str> {
    if !cfg.app_style_memory {
        return None;
    }
    let app_id = app_id?;
    let entry = cfg.app_styles.iter().find(|e| e.app == app_id)?;
    prompts
        .iter()
        .any(|p| p.id == entry.style)
        .then_some(entry.style.as_str())
}

/// Remember `style_id` for `app_id`: most recent first, one entry per app,
/// at most [`MAX_APPS`].
pub fn remember(list: &mut Vec<AppStyle>, app_id: &str, style_id: &str) {
    list.retain(|e| e.app != app_id);
    list.insert(
        0,
        AppStyle {
            app: app_id.to_string(),
            style: style_id.to_string(),
        },
    );
    list.truncate(MAX_APPS);
}

/// An F2 session starts in `app_id`: make that app's remembered style the
/// current one (this Mac only), so the overlay, the session and the rewrite
/// use it.
pub fn use_for_app(app: &AppHandle, app_id: Option<&str>) {
    let settings = crate::settings::get_settings(app);
    if !settings.post_process_enabled {
        return;
    }
    let cfg = config::load(app);
    let Some(id) = remembered(&cfg, app_id, &settings.post_process_prompts) else {
        return;
    };
    if settings.post_process_selected_prompt_id.as_deref() != Some(id) {
        debug!("Atype style: {id} remembered for {}", app_id.unwrap_or(""));
        super::style::set_current(app, id);
    }
}

/// Remember `style_id` for `app_id` (when memory is on).
pub fn remember_for_app(app: &AppHandle, app_id: &str, style_id: &str) {
    let result = config::update(app, |cfg| {
        if cfg.app_style_memory {
            remember(&mut cfg.app_styles, app_id, style_id);
        }
    });
    if let Err(e) = result {
        warn!("{e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompts() -> Vec<LLMPrompt> {
        ["atype_smart", "atype_email", "atype_english"]
            .iter()
            .map(|id| LLMPrompt {
                id: id.to_string(),
                name: id.to_string(),
                prompt: "${output}".into(),
            })
            .collect()
    }

    #[test]
    fn each_app_gets_its_own_style() {
        let mut cfg = AtypeConfig::default();
        remember(&mut cfg.app_styles, "com.apple.mail", "atype_email");
        remember(
            &mut cfg.app_styles,
            "com.tinyspeck.slackmacgap",
            "atype_smart",
        );
        let p = prompts();
        assert_eq!(
            remembered(&cfg, Some("com.apple.mail"), &p),
            Some("atype_email")
        );
        assert_eq!(
            remembered(&cfg, Some("com.tinyspeck.slackmacgap"), &p),
            Some("atype_smart")
        );
        assert_eq!(remembered(&cfg, Some("com.apple.Notes"), &p), None);
        assert_eq!(remembered(&cfg, None, &p), None);
    }

    #[test]
    fn the_last_style_used_wins_and_the_list_stays_small() {
        let mut list = Vec::new();
        remember(&mut list, "com.apple.mail", "atype_email");
        remember(&mut list, "com.apple.mail", "atype_english");
        assert_eq!(
            list,
            vec![AppStyle {
                app: "com.apple.mail".into(),
                style: "atype_english".into()
            }]
        );
        for i in 0..MAX_APPS + 5 {
            remember(&mut list, &format!("app.{i}"), "atype_smart");
        }
        assert_eq!(list.len(), MAX_APPS);
        // The most recent first; the oldest (mail) is forgotten.
        assert_eq!(list[0].app, format!("app.{}", MAX_APPS + 4));
        assert!(!list.iter().any(|e| e.app == "com.apple.mail"));
    }

    #[test]
    fn deleted_styles_and_memory_off_are_ignored() {
        let mut cfg = AtypeConfig::default();
        remember(&mut cfg.app_styles, "com.apple.mail", "prompt_gone");
        assert_eq!(remembered(&cfg, Some("com.apple.mail"), &prompts()), None);
        remember(&mut cfg.app_styles, "com.apple.mail", "atype_email");
        cfg.app_style_memory = false;
        assert_eq!(remembered(&cfg, Some("com.apple.mail"), &prompts()), None);
    }

    #[test]
    fn memory_is_on_by_default_and_old_files_load() {
        let cfg: AtypeConfig = serde_json::from_str(r#"{"zh_post_enabled": true}"#).unwrap();
        assert!(cfg.app_style_memory);
        assert!(cfg.app_styles.is_empty());
        let cfg: AtypeConfig = serde_json::from_str(
            r#"{"app_styles":[{"app":"com.apple.mail","style":"atype_email"}]}"#,
        )
        .unwrap();
        assert_eq!(cfg.app_styles[0].style, "atype_email");
    }
}
