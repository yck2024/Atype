//! First press with no speech model loaded, and model loads that fail.
//!
//! The model is not loaded at launch, and it unloads after the idle timeout,
//! so the first F1/F2 press often finds it missing. Instead of opening the
//! microphone while the model loads in parallel, the press waits here: the
//! recording indicator shows "Loading speech model…", then "Ready", then the
//! press goes on to record as usual. A load that fails is retried once; if it
//! still fails the indicator says so and the app keeps running.
//!
//! Hooks:
//! - `TranscriptionManager::initiate_model_load` → [`load_with_retry`]
//! - `actions::TranscribeAction::start` → [`ensure_model_ready`]
//! - `transcription_coordinator::run_effect` → [`take_waited`] (a hold is
//!   measured from when recording began, not from a key-down that waited)

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, Result};
use log::{error, info, warn};
use tauri::{AppHandle, Emitter};

use crate::managers::transcription::TranscriptionManager;

/// Attempts per load: the first try plus one automatic retry.
pub const LOAD_ATTEMPTS: u32 = 2;
/// Pause before the retry, so a transient failure (GPU or file still busy
/// right after launch) has a moment to clear.
pub const RETRY_DELAY: Duration = Duration::from_millis(500);
/// How long a press waits for the model before giving up. Covers both
/// attempts of a large model on a slow first (uncached) load.
const LOAD_WAIT: Duration = Duration::from_secs(90);
/// How long "Ready" stays on screen before recording starts.
const READY_MS: u64 = 350;
/// How long the failure message stays on screen.
const FAILED_MS: u64 = 3000;

/// Set when the last start waited for the model; read once by the coordinator.
static WAITED: AtomicBool = AtomicBool::new(false);

/// Run `load` until it succeeds, at most `attempts` times, `delay` apart.
/// A panic inside `load` counts as a failed attempt instead of unwinding into
/// the caller, so a crashing load can never take the app down with it.
pub fn load_with_retry<F>(attempts: u32, delay: Duration, mut load: F) -> Result<()>
where
    F: FnMut() -> Result<()>,
{
    let attempts = attempts.max(1);
    let mut last = anyhow!("model load was not attempted");
    for attempt in 1..=attempts {
        let outcome = catch_unwind(AssertUnwindSafe(&mut load))
            .unwrap_or_else(|panic| Err(anyhow!("model load panicked: {}", panic_text(&*panic))));
        match outcome {
            Ok(()) => {
                if attempt > 1 {
                    info!("Model loaded on attempt {attempt}");
                }
                return Ok(());
            }
            Err(e) => {
                if attempt < attempts {
                    warn!("Model load attempt {attempt} of {attempts} failed: {e}; retrying");
                    thread::sleep(delay);
                } else {
                    error!("Model load failed after {attempts} attempts: {e}");
                }
                last = e;
            }
        }
    }
    Err(last)
}

fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string())
}

/// Make sure the speech model is loaded before a recording starts. Returns at
/// once when it is already loaded. Otherwise shows the loading state, waits
/// for the load (and its retry), shows "Ready", and returns `true`; returns
/// `false` after showing the failure when no model could be loaded.
pub fn ensure_model_ready(app: &AppHandle, tm: &TranscriptionManager, command: bool) -> bool {
    WAITED.store(false, Ordering::SeqCst);
    if tm.is_model_loaded() {
        return true;
    }

    info!("Speech model not loaded yet; waiting for it before recording");
    let _ = app.emit("atype-command-mode", command);
    show(app, "model_loading");
    tm.initiate_model_load();

    if tm.wait_for_model_load(LOAD_WAIT) {
        show(app, "model_ready");
        thread::sleep(Duration::from_millis(READY_MS));
        WAITED.store(true, Ordering::SeqCst);
        return true;
    }

    warn!("Speech model is not available; this press does not record");
    crate::overlay::show_briefly(app, "model_failed", FAILED_MS);
    false
}

/// Whether the last start waited for the model to load. Clears the flag.
pub fn take_waited() -> bool {
    WAITED.swap(false, Ordering::SeqCst)
}

fn show(app: &AppHandle, state: &str) {
    crate::overlay::show_model_state(app, state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn retry_recovers_from_a_panicking_first_load() {
        let calls = Cell::new(0);
        let result = load_with_retry(2, Duration::ZERO, || {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                panic!("simulated crash while loading the model");
            }
            Ok(())
        });
        assert!(result.is_ok());
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn retry_recovers_from_a_failed_first_load() {
        let calls = Cell::new(0);
        let result = load_with_retry(2, Duration::ZERO, || {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                anyhow::bail!("GPU busy");
            }
            Ok(())
        });
        assert!(result.is_ok());
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn two_failed_loads_return_the_error_instead_of_crashing() {
        let calls = Cell::new(0);
        let result = load_with_retry(2, Duration::ZERO, || {
            calls.set(calls.get() + 1);
            panic!("simulated crash while loading the model");
        });
        let err = result.expect_err("both attempts failed");
        assert!(err.to_string().contains("simulated crash"), "{err}");
        assert_eq!(calls.get(), 2, "retried exactly once");
    }

    #[test]
    fn a_first_success_is_not_retried() {
        let calls = Cell::new(0);
        let result = load_with_retry(2, Duration::ZERO, || {
            calls.set(calls.get() + 1);
            Ok(())
        });
        assert!(result.is_ok());
        assert_eq!(calls.get(), 1);
    }
}
