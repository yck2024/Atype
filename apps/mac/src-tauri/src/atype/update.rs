//! In-app updates: Tauri's updater against the `latest.json` attached to the
//! newest GitHub release (endpoint and public key in `tauri.conf.json`,
//! release steps in `apps/mac/README.md`).
//!
//! - A quiet check runs shortly after launch, then about once a day. It says
//!   nothing unless a newer version exists.
//! - 「檢查更新...」 in the tray menu runs the same check and also reports
//!   "up to date" and errors.
//! - A newer version is offered in a native alert (Update Now / Later), shown
//!   only while no recording or transcription is running.
//! - Update Now downloads the update, verifies its signature, replaces
//!   Atype.app and restarts Atype once it is idle again.
//!
//! Debug builds (`bun run tauri dev`) never check: there is no Atype.app to
//! replace.

use crate::tray_i18n::{get_tray_translations, TrayStrings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::UpdaterExt;

/// Wait after launch before the first check, so startup work comes first.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
/// How often the background thread wakes to see whether a check is due.
/// Kept short because a sleeping Mac pauses this timer.
const TICK: Duration = Duration::from_secs(60 * 60);
/// Time between automatic checks.
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// How often to look again while waiting for a recording to finish.
const IDLE_POLL: Duration = Duration::from_secs(2);

/// A check, prompt or install is in progress. Keeps a second check (the daily
/// one, or another tray click) from opening a second alert.
static RUNNING: AtomicBool = AtomicBool::new(false);

struct RunningGuard;

impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Starts the launch and daily checks. Called once from [`super::init`].
pub fn init(app: &AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("atype-update".into())
        .spawn(move || {
            std::thread::sleep(FIRST_CHECK_DELAY);
            let mut last_check = None;
            loop {
                let now = SystemTime::now();
                if is_due(last_check, now) && auto_checks_enabled(&app) {
                    last_check = Some(now);
                    run(&app, false);
                }
                std::thread::sleep(TICK);
            }
        });
    if let Err(e) = spawned {
        log::error!("Failed to start the update check thread: {e}");
    }
}

/// 「檢查更新...」 in the tray menu: check now and say what was found.
pub fn check_now(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        if cfg!(debug_assertions) {
            let strings = strings(&app);
            info(&app, &strings, &strings.update_dev_build);
            return;
        }
        run(&app, true);
    });
}

/// Whether an automatic check is due: never checked yet, a day has passed, or
/// the clock went backwards.
fn is_due(last_check: Option<SystemTime>, now: SystemTime) -> bool {
    match last_check {
        None => true,
        Some(last) => now
            .duration_since(last)
            .map_or(true, |elapsed| elapsed >= CHECK_INTERVAL),
    }
}

fn auto_checks_enabled(app: &AppHandle) -> bool {
    crate::settings::update_checks_effectively_enabled(&crate::settings::get_settings(app))
}

fn strings(app: &AppHandle) -> TrayStrings {
    get_tray_translations(Some(crate::settings::get_settings(app).app_language))
}

/// Recording or transcribing (including the paste at the end).
fn is_busy(app: &AppHandle) -> bool {
    crate::tray::is_busy(app)
}

/// Blocks until Atype has been idle for two polls in a row, so an alert or a
/// restart never lands in the middle of a dictation.
fn wait_until_idle(app: &AppHandle) {
    let mut idle_polls = 0;
    while idle_polls < 2 {
        idle_polls = if is_busy(app) { 0 } else { idle_polls + 1 };
        std::thread::sleep(IDLE_POLL);
    }
}

/// One check. `manual` (from the tray) also reports "up to date" and errors;
/// the automatic check only speaks when there is an update.
fn run(app: &AppHandle, manual: bool) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        log::info!("Update check skipped: another check or prompt is open");
        return;
    }
    let _guard = RunningGuard;
    let strings = strings(app);

    let checked = app
        .updater()
        .and_then(|updater| tauri::async_runtime::block_on(updater.check()));
    let update = match checked {
        Ok(Some(update)) => update,
        Ok(None) => {
            log::info!("Update check: Atype is up to date");
            if manual {
                let message = strings
                    .update_up_to_date
                    .replace("{current}", &app.package_info().version.to_string());
                info(app, &strings, &message);
            }
            return;
        }
        Err(e) => {
            log::warn!("Update check failed: {e}");
            if manual {
                let message = strings
                    .update_check_failed
                    .replace("{error}", &e.to_string());
                error(app, &strings, &message);
            }
            return;
        }
    };
    log::info!(
        "Update available: {} -> {}",
        update.current_version,
        update.version
    );

    wait_until_idle(app);
    let accepted = app
        .dialog()
        .message(
            strings
                .update_available_message
                .replace("{current}", &update.current_version),
        )
        .title(
            strings
                .update_available_title
                .replace("{version}", &update.version),
        )
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(
            strings.update_now.clone(),
            strings.update_later.clone(),
        ))
        .blocking_show();
    if !accepted {
        log::info!("Update to {} postponed", update.version);
        return;
    }

    log::info!("Downloading update {}", update.version);
    let installed = tauri::async_runtime::block_on(update.download_and_install(|_, _| {}, || {}));
    if let Err(e) = installed {
        log::error!("Update to {} failed: {e}", update.version);
        let message = strings.update_failed.replace("{error}", &e.to_string());
        error(app, &strings, &message);
        return;
    }

    // The new Atype.app is in place; restart into it once nothing is running
    // (a dictation may have started while the update downloaded).
    log::info!("Update {} installed, restarting", update.version);
    wait_until_idle(app);
    app.restart();
}

fn info(app: &AppHandle, strings: &TrayStrings, message: &str) {
    show(app, strings, message, MessageDialogKind::Info);
}

fn error(app: &AppHandle, strings: &TrayStrings, message: &str) {
    show(app, strings, message, MessageDialogKind::Error);
}

fn show(app: &AppHandle, strings: &TrayStrings, message: &str, kind: MessageDialogKind) {
    app.dialog()
        .message(message)
        .title("Atype")
        .kind(kind)
        .buttons(MessageDialogButtons::OkCustom(strings.update_ok.clone()))
        .blocking_show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_check_is_due() {
        assert!(is_due(None, SystemTime::now()));
    }

    #[test]
    fn checks_again_after_a_day() {
        let last = SystemTime::now();
        assert!(!is_due(Some(last), last + Duration::from_secs(60 * 60)));
        assert!(!is_due(
            Some(last),
            last + CHECK_INTERVAL - Duration::from_secs(1)
        ));
        assert!(is_due(Some(last), last + CHECK_INTERVAL));
    }

    #[test]
    fn checks_when_the_clock_goes_backwards() {
        let last = SystemTime::now();
        assert!(is_due(Some(last), last - Duration::from_secs(60)));
    }
}
