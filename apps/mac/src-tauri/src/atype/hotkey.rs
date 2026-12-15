//! macOS sends a synthetic Fn flag with F1 and F2 events (Atype's default
//! shortcuts) even in standard function-key mode. The event tap needs that flag
//! to match; bindings and Carbon accelerators treat it as part of the key, not
//! as a separate modifier.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{mpsc, Mutex};

use handy_keys::{Hotkey, Key, Modifiers};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{Code, Shortcut};

use crate::settings::AppSettings;
use crate::transcription_coordinator::InputSource;

fn is_macos_fkey(hotkey: Hotkey) -> bool {
    cfg!(target_os = "macos") && matches!(hotkey.key, Some(Key::F1 | Key::F2))
}

pub(crate) fn without_synthetic_fn(mut hotkey: Hotkey) -> Hotkey {
    if is_macos_fkey(hotkey) {
        hotkey.modifiers.remove(Modifiers::FN);
    }
    hotkey
}

pub fn parse(binding: &str) -> handy_keys::Result<Hotkey> {
    binding.parse().map(without_synthetic_fn)
}

pub fn canonical(binding: &str) -> Cow<'_, str> {
    match parse(binding) {
        Ok(hotkey) if is_macos_fkey(hotkey) => Cow::Owned(hotkey.to_handy_string()),
        _ => Cow::Borrowed(binding),
    }
}

pub fn for_tap(binding: &str) -> handy_keys::Result<Hotkey> {
    let mut hotkey = binding.parse()?;
    if is_macos_fkey(hotkey) {
        hotkey.modifiers.insert(Modifiers::FN);
    }
    Ok(hotkey)
}

pub fn for_tauri(binding: &str) -> Cow<'_, str> {
    let tokens = binding.split('+');
    let is_fn = |token: &str| {
        let token = token.trim();
        token.eq_ignore_ascii_case("fn") || token.eq_ignore_ascii_case("function")
    };
    if cfg!(target_os = "macos")
        && tokens.clone().any(|token| {
            let token = token.trim();
            token.eq_ignore_ascii_case("f1") || token.eq_ignore_ascii_case("f2")
        })
        && tokens.clone().any(is_fn)
    {
        Cow::Owned(
            tokens
                .filter(|token| !is_fn(token))
                .collect::<Vec<_>>()
                .join("+")
                .trim()
                .to_owned(),
        )
    } else {
        Cow::Borrowed(binding)
    }
}

pub fn is_fkey_binding(binding: &str) -> bool {
    cfg!(target_os = "macos") && binding.parse().is_ok_and(is_macos_fkey)
}

type Owner = (String, InputSource);

#[derive(Default)]
struct FKeyOwners(HashMap<u32, Owner>);

impl FKeyOwners {
    fn update(
        &mut self,
        shortcut: Shortcut,
        owner: Owner,
        registering: bool,
        operation: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        if !registering && self.0.get(&shortcut.id()) != Some(&owner) {
            return Ok(());
        }
        operation()?;
        if registering {
            self.0.insert(shortcut.id(), owner);
        } else {
            self.0.remove(&shortcut.id());
        }
        Ok(())
    }
}

pub fn update_tauri_registration(
    app: &AppHandle,
    shortcut: Shortcut,
    owner: Owner,
    registering: bool,
    operation: impl FnOnce(&AppHandle) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    if !cfg!(target_os = "macos") || !matches!(shortcut.key, Code::F1 | Code::F2) {
        return operation(app);
    }
    let (tx, rx) = mpsc::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if handle.try_state::<Mutex<FKeyOwners>>().is_none() {
            handle.manage(Mutex::new(FKeyOwners::default()));
        }
        let result = handle.state::<Mutex<FKeyOwners>>().lock().unwrap().update(
            shortcut,
            owner,
            registering,
            || operation(&handle),
        );
        let _ = tx.send(result);
    })
    .map_err(|err| err.to_string())?;
    rx.recv().map_err(|err| err.to_string())?
}

fn main_key(binding: &str) -> Option<Key> {
    binding.parse::<Hotkey>().ok().and_then(|h| h.key)
}

/// Whether the F1/F2 key of `binding` is physically down right now.
#[cfg(target_os = "macos")]
fn fkey_is_down(binding: &str) -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    }
    // kCGEventSourceStateHIDSystemState; kVK_F1 / kVK_F2.
    const HID_SYSTEM_STATE: i32 = 1;
    let keycode = match main_key(binding) {
        Some(Key::F1) => 0x7A,
        Some(Key::F2) => 0x78,
        _ => return false,
    };
    unsafe { CGEventSourceKeyState(HID_SYSTEM_STATE, keycode) }
}

#[cfg(not(target_os = "macos"))]
fn fkey_is_down(_binding: &str) -> bool {
    false
}

/// handy-keys ends a hotkey on any modifier event whose flags no longer
/// match it. macOS puts the synthetic Fn flag only on the F-key's own events,
/// so pressing and letting go of Shift (or any modifier) while F1/F2 is held
/// looked like F1/F2 being released, and ended the recording early. This
/// holds such a release back while the key is still physically down and
/// delivers it once the key really comes up.
///
/// The Shift+F2 style binding is exempt: its release does nothing, and
/// holding it back would make the next Shift+F2 match during the same F2
/// hold look like a repeat and swallow it.
#[derive(Default)]
pub struct HeldFKeys {
    /// `(binding id, hotkey string)` whose release is held back.
    held: Vec<(String, String)>,
    /// The Shift+F2 style hotkey, until its F key comes up. Other bindings on
    /// that key are not pressed meanwhile.
    style: Option<String>,
}

impl HeldFKeys {
    /// Whether to deliver this event from the hotkey manager.
    pub fn forward(&mut self, binding_id: &str, hotkey: &str, is_pressed: bool) -> bool {
        self.forward_with(binding_id, hotkey, is_pressed, fkey_is_down)
    }

    /// Releases held back whose key has come up since; deliver them.
    pub fn released(&mut self) -> Vec<(String, String)> {
        self.released_with(fkey_is_down)
    }

    fn forward_with(
        &mut self,
        binding_id: &str,
        hotkey: &str,
        is_pressed: bool,
        is_down: impl Fn(&str) -> bool,
    ) -> bool {
        self.style = self.style.take().filter(|style| is_down(style));
        if binding_id == super::style::BINDING_ID {
            if is_pressed && is_fkey_binding(hotkey) {
                self.style = Some(hotkey.to_string());
            }
            return true;
        }
        let before = self.held.len();
        self.held.retain(|(id, _)| id != binding_id);
        let was_held = self.held.len() != before;
        if is_pressed {
            // The manager matched the still-held key again: same hold.
            let styled = self
                .style
                .as_deref()
                .is_some_and(|style| main_key(style) == main_key(hotkey));
            return !was_held && !styled;
        }
        if is_fkey_binding(hotkey) && is_down(hotkey) {
            self.held.push((binding_id.to_string(), hotkey.to_string()));
            return false;
        }
        true
    }

    fn released_with(&mut self, is_down: impl Fn(&str) -> bool) -> Vec<(String, String)> {
        let (up, still): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|(_, hotkey)| !is_down(hotkey));
        self.held = still;
        self.style = self.style.take().filter(|style| is_down(style));
        up
    }
}

pub fn fkey_conflict(settings: &AppSettings, id: &str, binding: &str) -> bool {
    let Ok(candidate) = parse(binding) else {
        return false;
    };
    is_macos_fkey(candidate)
        && settings.bindings.iter().any(|(other_id, other)| {
            other_id != id && parse(&other.current_binding).is_ok_and(|key| key == candidate)
        })
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn f1_drops_fn_when_recorded_and_preserves_other_modifiers() {
        assert_eq!(canonical("fn+f1"), "f1");
        assert_eq!(canonical("Shift_Right + Function + F1"), "shift_right+f1");
        assert_eq!(canonical("f1"), "f1");
    }

    #[test]
    fn f2_is_treated_like_f1() {
        assert_eq!(canonical("fn+f2"), "f2");
        assert_eq!(canonical("Shift_Right + Function + F2"), "shift_right+f2");
        assert_eq!(for_tap("f2").unwrap(), "fn+f2".parse().unwrap());
        assert_eq!(for_tauri("fn+f2"), "f2");
        assert!(is_fkey_binding("f2"));
        let mut settings = crate::settings::get_default_settings();
        settings
            .bindings
            .get_mut("transcribe")
            .unwrap()
            .current_binding = "fn+f2".into();
        assert!(fkey_conflict(
            &settings,
            "transcribe_with_post_process",
            "f2"
        ));
    }

    #[test]
    fn shift_f2_is_its_own_hotkey() {
        // The tap must not match F2 for Shift+F2 or the other way round.
        let f2 = for_tap("f2").unwrap();
        let shift_f2 = for_tap("shift+f2").unwrap();
        assert_ne!(f2, shift_f2);
        assert_eq!(shift_f2, for_tap("fn+shift+f2").unwrap());
        assert!(f2.modifiers.matches(Modifiers::FN));
        assert!(!f2.modifiers.matches(Modifiers::FN | Modifiers::SHIFT_LEFT));
        assert!(shift_f2
            .modifiers
            .matches(Modifiers::FN | Modifiers::SHIFT_LEFT));
        assert!(!shift_f2.modifiers.matches(Modifiers::FN));
        assert_eq!(canonical("fn+shift+f2"), "shift+f2");
        assert_eq!(for_tauri("fn+shift+f2"), "shift+f2");
        // Conflict checks keep them apart too.
        let settings = crate::settings::get_default_settings();
        assert_eq!(
            settings.bindings["cycle_ai_style"].current_binding,
            "shift+f2"
        );
        assert!(!fkey_conflict(&settings, "cycle_ai_style", "shift+f2"));
        assert!(fkey_conflict(&settings, "cycle_ai_style", "f2"));
        assert!(fkey_conflict(
            &settings,
            "transcribe_with_post_process",
            "fn+shift+f2"
        ));
    }

    #[test]
    fn shift_while_f2_is_held_does_not_release_it() {
        let mut held = HeldFKeys::default();
        let down = |_: &str| true;
        let up = |_: &str| false;
        let id = "transcribe_with_post_process";
        assert!(held.forward_with(id, "f2", true, down));
        // Letting go of Shift: the manager reports a release, F2 is still down.
        assert!(!held.forward_with(id, "f2", false, down));
        assert!(held.released_with(down).is_empty());
        // F2 comes up: the release is delivered once.
        assert_eq!(
            held.released_with(up),
            vec![(id.to_string(), "f2".to_string())]
        );
        assert!(held.released_with(up).is_empty());
    }

    #[test]
    fn shift_f2_while_f2_is_held_never_releases_f2() {
        let mut held = HeldFKeys::default();
        let down = |_: &str| true;
        let f2 = "transcribe_with_post_process";
        let style = crate::atype::style::BINDING_ID;
        assert!(held.forward_with(f2, "f2", true, down));
        for _ in 0..2 {
            // Shift goes down and F2 repeats with it: the style binding
            // matches; F2's own binding gets no event.
            assert!(held.forward_with(style, "shift+f2", true, down));
            // Shift comes up: both report a release. F2's is held back (the
            // recording goes on), the style binding's passes, so the next
            // Shift+F2 is a new press, not a repeat.
            assert!(!held.forward_with(f2, "f2", false, down));
            assert!(held.forward_with(style, "shift+f2", false, down));
            // F2 repeats without Shift: the same hold, swallowed.
            assert!(!held.forward_with(f2, "f2", true, down));
        }
        assert!(held.released_with(down).is_empty());
    }

    #[test]
    fn shift_coming_up_first_after_shift_f2_does_not_press_f2() {
        let mut held = HeldFKeys::default();
        let down = |_: &str| true;
        let up = |_: &str| false;
        let f2 = "transcribe_with_post_process";
        let style = crate::atype::style::BINDING_ID;
        // A tap locks the recording: F2's release is a real one.
        assert!(held.forward_with(f2, "f2", true, down));
        assert!(held.forward_with(f2, "f2", false, up));
        // Shift+F2, then Shift comes up first and F2 repeats without it.
        assert!(held.forward_with(style, "shift+f2", true, down));
        assert!(held.forward_with(style, "shift+f2", false, down));
        assert!(!held.forward_with(f2, "f2", true, down));
        assert!(held.released_with(down).is_empty());
        // F2 comes up; the next press is a real one.
        assert!(held.forward_with(f2, "f2", false, up));
        assert!(held.forward_with(f2, "f2", true, down));
        // Also when F2 came up without any event of its own binding.
        assert!(held.forward_with(style, "shift+f2", true, down));
        assert!(held.released_with(up).is_empty());
        assert!(held.forward_with(f2, "f2", true, down));
    }

    #[test]
    fn a_matched_press_while_held_back_is_the_same_hold() {
        let mut held = HeldFKeys::default();
        let down = |_: &str| true;
        let id = "transcribe";
        assert!(!held.forward_with(id, "f1", false, down));
        // Key repeat matches F1 again: swallow it, the real key-up follows.
        assert!(!held.forward_with(id, "f1", true, down));
        assert!(held.forward_with(id, "f1", false, |_: &str| false));
        assert!(held.released_with(|_: &str| false).is_empty());
    }

    #[test]
    fn other_releases_pass_through() {
        let mut held = HeldFKeys::default();
        let down = |_: &str| true;
        assert!(held.forward_with("transcribe", "f1", false, |_: &str| false));
        assert!(held.forward_with("cancel", "escape", false, down));
        assert!(held.forward_with("transcribe", "option+space", false, down));
        assert!(held.released_with(|_: &str| false).is_empty());
    }

    #[test]
    fn f1_alone_gets_fn_for_the_existing_tap() {
        assert_eq!(for_tap("f1").unwrap(), "fn+f1".parse().unwrap());
        assert_eq!(
            for_tap("fn+shift+f1").unwrap(),
            for_tap("shift+f1").unwrap()
        );
        for binding in [
            "option+space",
            "fn",
            "fn+space",
            "f3",
            "fn+f3",
            "fn+f20",
            "f24",
        ] {
            assert_eq!(canonical(binding), binding);
            assert_eq!(for_tap(binding).ok(), binding.parse::<Hotkey>().ok());
        }
    }

    #[test]
    fn f1_unregistration_requires_the_successful_binding_and_backend() {
        let mut owners = FKeyOwners::default();
        let shortcut: Shortcut = "f1".parse().unwrap();
        let alias: Shortcut = for_tauri("fn+f1").parse().unwrap();
        let main = ("transcribe".into(), InputSource::Tauri);
        let ai = ("transcribe_with_post_process".into(), InputSource::Tauri);
        let shadow = ("transcribe".into(), InputSource::Carbon);
        owners
            .update(shortcut, main.clone(), true, || Ok(()))
            .unwrap();
        assert!(owners
            .update(alias, ai.clone(), true, || Err("already registered".into()))
            .is_err());
        for other in [ai, shadow] {
            owners
                .update(alias, other, false, || {
                    panic!("non-owner tried to unregister F1")
                })
                .unwrap();
        }
        assert!(owners
            .update(alias, main.clone(), false, || Err("native error".into()))
            .is_err());
        let mut removed = false;
        owners
            .update(alias, main.clone(), false, || {
                removed = true;
                Ok(())
            })
            .unwrap();
        assert!(removed);
        owners
            .update(shortcut, main, false, || {
                panic!("registration was already removed")
            })
            .unwrap();
    }

    #[test]
    fn stored_bindings_reserve_f1_even_when_not_registered() {
        let mut settings = crate::settings::get_default_settings();
        settings.post_process_enabled = false;
        settings
            .bindings
            .get_mut("transcribe")
            .unwrap()
            .current_binding = "option+space".into();
        for (existing, candidate) in [
            ("fn+f1", "f1"),
            ("f1", "function + F1"),
            ("fn+shift+f1", "shift+f1"),
        ] {
            settings
                .bindings
                .get_mut("transcribe_with_post_process")
                .unwrap()
                .current_binding = existing.into();
            assert!(fkey_conflict(&settings, "transcribe", candidate));
            assert!(fkey_conflict(&settings, "cancel", candidate));
            assert!(!fkey_conflict(
                &settings,
                "transcribe_with_post_process",
                candidate
            ));
            assert!(!fkey_conflict(&settings, "transcribe", "command+f1"));
        }
        assert!(!fkey_conflict(&settings, "transcribe", "escape"));
    }
}
