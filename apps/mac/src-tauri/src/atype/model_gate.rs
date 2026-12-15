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
//! - `utils::cancel_operation` and the cancel binding in `shortcut/handler.rs`
//!   → [`cancel_wait`] / [`is_waiting`] (Esc cancels a press waiting for the model)
//! - `transcription_coordinator::run_effect` → [`take_waited`] (a hold is
//!   measured from when recording began, not from a key-down that waited)

use std::fmt;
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

/// How often a waiting press looks at the cancel flag.
const POLL_SLICE: Duration = Duration::from_millis(100);

/// Set when the last start waited for the model; read once by the coordinator.
static WAITED: AtomicBool = AtomicBool::new(false);
/// A press is waiting for the model (Esc may cancel it).
static WAITING: AtomicBool = AtomicBool::new(false);
/// Esc was pressed while a press was waiting.
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// A model load that ended in a panic (as opposed to returning an error).
#[derive(Debug)]
pub struct LoadPanicked(String);

impl fmt::Display for LoadPanicked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "model load panicked: {}", self.0)
    }
}

impl std::error::Error for LoadPanicked {}

/// How a cancellable wait ended.
#[derive(Debug, PartialEq, Eq)]
enum Wait {
    Done,
    TimedOut,
    Cancelled,
}

/// Call `step(slice)` repeatedly until it returns `true` (done), `total` has
/// elapsed, or `cancelled` is set. `step` blocks for at most its argument.
fn wait_cancellable<F>(total: Duration, cancelled: &AtomicBool, mut step: F) -> Wait
where
    F: FnMut(Duration) -> bool,
{
    let mut left = total;
    loop {
        if cancelled.load(Ordering::SeqCst) {
            return Wait::Cancelled;
        }
        if left.is_zero() {
            return Wait::TimedOut;
        }
        let slice = left.min(POLL_SLICE);
        if step(slice) {
            return Wait::Done;
        }
        left -= slice;
    }
}

/// Whether a press is waiting for the speech model (Esc can cancel it).
pub fn is_waiting() -> bool {
    WAITING.load(Ordering::SeqCst)
}

/// Cancel a press that is waiting for the speech model; the load itself keeps
/// running in the background. Does nothing when no press is waiting.
pub fn cancel_wait() {
    if is_waiting() {
        CANCELLED.store(true, Ordering::SeqCst);
    }
}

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
            .unwrap_or_else(|panic| Err(LoadPanicked(panic_text(&*panic)).into()));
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
/// `false` after showing the failure when no model could be loaded, or after
/// Esc cancelled the wait (the load keeps running in the background).
pub fn ensure_model_ready(app: &AppHandle, tm: &TranscriptionManager, command: bool) -> bool {
    WAITED.store(false, Ordering::SeqCst);
    if tm.is_model_loaded() {
        return true;
    }

    info!("Speech model not loaded yet; waiting for it before recording");
    CANCELLED.store(false, Ordering::SeqCst);
    WAITING.store(true, Ordering::SeqCst);
    crate::shortcut::register_cancel_shortcut(app);
    let _ = app.emit("atype-command-mode", command);
    show(app, "model_loading");
    tm.initiate_model_load();

    let mut outcome =
        wait_cancellable(LOAD_WAIT, &CANCELLED, |slice| tm.wait_for_model_load(slice));
    let loaded = outcome == Wait::Done && tm.is_model_loaded();
    if loaded {
        show(app, "model_ready");
        outcome = wait_cancellable(Duration::from_millis(READY_MS), &CANCELLED, |slice| {
            thread::sleep(slice);
            false
        });
    }
    WAITING.store(false, Ordering::SeqCst);

    if CANCELLED.swap(false, Ordering::SeqCst) || outcome == Wait::Cancelled {
        info!("Press cancelled while waiting for the speech model");
        return false;
    }
    if loaded {
        WAITED.store(true, Ordering::SeqCst);
        return true;
    }

    warn!("Speech model is not available; this press does not record");
    crate::shortcut::unregister_cancel_shortcut(app);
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
        assert!(err.is::<LoadPanicked>());
        assert_eq!(calls.get(), 2, "retried exactly once");
    }

    #[test]
    fn two_returned_errors_are_not_reported_as_panics() {
        let result = load_with_retry(2, Duration::ZERO, || anyhow::bail!("not downloaded"));
        let err = result.expect_err("both attempts failed");
        assert!(!err.is::<LoadPanicked>());
    }

    #[test]
    fn wait_ends_when_the_load_finishes() {
        let cancelled = AtomicBool::new(false);
        let mut slices = 0;
        let outcome = wait_cancellable(Duration::from_secs(5), &cancelled, |_| {
            slices += 1;
            slices == 3
        });
        assert_eq!(outcome, Wait::Done);
        assert_eq!(slices, 3);
    }

    #[test]
    fn wait_gives_up_after_the_total_time() {
        let cancelled = AtomicBool::new(false);
        let mut waited = Duration::ZERO;
        let outcome = wait_cancellable(Duration::from_millis(250), &cancelled, |slice| {
            waited += slice;
            false
        });
        assert_eq!(outcome, Wait::TimedOut);
        assert_eq!(waited, Duration::from_millis(250));
    }

    #[test]
    fn cancel_during_the_wait_stops_it_without_waiting_out_the_load() {
        let cancelled = AtomicBool::new(false);
        let mut slices = 0;
        let outcome = wait_cancellable(Duration::from_secs(90), &cancelled, |_| {
            slices += 1;
            if slices == 2 {
                cancelled.store(true, Ordering::SeqCst);
            }
            false
        });
        assert_eq!(outcome, Wait::Cancelled);
        assert_eq!(slices, 2);
    }

    #[test]
    fn cancel_only_counts_while_a_press_is_waiting() {
        CANCELLED.store(false, Ordering::SeqCst);
        WAITING.store(false, Ordering::SeqCst);
        cancel_wait();
        assert!(!CANCELLED.load(Ordering::SeqCst), "nothing is waiting");

        WAITING.store(true, Ordering::SeqCst);
        assert!(is_waiting());
        cancel_wait();
        assert!(CANCELLED.load(Ordering::SeqCst));

        CANCELLED.store(false, Ordering::SeqCst);
        WAITING.store(false, Ordering::SeqCst);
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
