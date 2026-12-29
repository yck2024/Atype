//! A second provider and model for the LLM step, for when the selected one
//! fails: for example a main endpoint that is reachable only on some networks.
//!
//! With a fallback set, each model has its own limit: the fallback the whole
//! time budget of the call, the main one what `llm_main_wait_secs` says:
//! that many seconds, or automatically [`MAIN_SHARE_PERCENT`] of the budget
//! but never more than [`MAX_MAIN_WAIT`]. When the main model is
//! down ([`Failure::Down`]) and the fallback answers, the order is reversed
//! ([`Order`]): the fallback is asked first until the user switches back, the
//! app restarts or the day changes. The user is told once, and the card of
//! every session that uses the LLM shows it. A main model that is only too
//! slow counts as down when the user chose that (see [`main_timeout`]).
//! Without a fallback, the call is the same single attempt as ever. See
//! `docs/adr/0003-llm-fallback.md`.

use super::attempts::{ErrorKind, Recorder, Role, Why};
use super::config::AtypeConfig;
use super::request_fields::{Exchange, Fields};
use crate::settings::{AppSettings, PostProcessProvider, APPLE_INTELLIGENCE_PROVIDER_ID};
use chrono::NaiveDate;
use log::{info, warn};
use serde::{Deserialize, Deserializer, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::time::error::Elapsed;

/// The waits for the main model that can be chosen, in seconds.
pub const MAIN_WAIT_SECS: RangeInclusive<u32> = 2..=30;
/// Automatic wait: this share of the time budget for the main model.
const MAIN_SHARE_PERCENT: u32 = 60;
/// And never longer than this, so a long F2 budget does not mean a long wait.
const MAX_MAIN_WAIT: Duration = Duration::from_secs(4);
/// Longest wait for the main endpoint to accept a connection (never more than
/// half of the main model's limit), however long its answer may take.
const MAX_CONNECT: Duration = Duration::from_secs(1);

/// A chosen wait brought into [`MAIN_WAIT_SECS`].
pub fn clamp_main_wait(secs: u32) -> u32 {
    secs.clamp(*MAIN_WAIT_SECS.start(), *MAIN_WAIT_SECS.end())
}

/// Read `llm_main_wait_secs`: any number is rounded and clamped, anything else
/// is automatic, so a wrong value does not reset the rest of `atype.json`.
pub fn main_wait_or_automatic<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u32>, D::Error> {
    Ok(serde_json::Value::deserialize(deserializer)?
        .as_f64()
        .map(|secs| clamp_main_wait(secs.round() as u32)))
}

/// Read `llm_timeout_stays_on_fallback`: anything but `true` or `false` is the
/// default, so a wrong value does not reset the rest of `atype.json`.
pub fn bool_or_off<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(deserializer)?
        .as_bool()
        .unwrap_or(false))
}

/// The fallback in `atype.json`. The address and key are the ones stored for
/// that provider unless the fallback has its own ([`use_own_endpoint`]); it
/// may be the main provider with another model.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, Type)]
#[serde(default)]
pub struct LlmFallback {
    pub provider_id: String,
    pub model: String,
}

impl LlmFallback {
    /// Trimmed, or an error when the provider cannot be a fallback. Apple
    /// Intelligence cannot: its call blocks and ignores the time budget.
    pub fn checked(self, settings: &AppSettings) -> Result<Self, String> {
        if self.provider_id == APPLE_INTELLIGENCE_PROVIDER_ID
            || settings.post_process_provider(&self.provider_id).is_none()
        {
            return Err(format!(
                "Provider '{}' cannot be a fallback",
                self.provider_id
            ));
        }
        Ok(Self {
            model: self.model.trim().to_string(),
            ..self
        })
    }

    /// A copy of `settings` that selects the fallback. `None` when it is not
    /// usable (no model yet, or a provider that cannot be a fallback).
    fn select(&self, settings: &AppSettings) -> Option<AppSettings> {
        let fallback = self.clone().checked(settings).ok()?;
        if fallback.model.is_empty() {
            return None;
        }
        let mut settings = settings.clone();
        settings.post_process_provider_id = fallback.provider_id.clone();
        settings
            .post_process_models
            .insert(fallback.provider_id, fallback.model);
        Some(settings)
    }
}

/// Whether the address of `provider` can be edited.
pub fn address_editable(provider: &PostProcessProvider) -> bool {
    provider.allow_base_url_edit || provider.id == "custom"
}

/// Put the fallback's own address and key for `provider`, as far as it has
/// them, into `settings`: a copy made for a call to the fallback, never the
/// main model's. The saved key is meant for the saved address, so it is not
/// sent to an address of the fallback's own.
pub fn use_own_endpoint(settings: &mut AppSettings, cfg: &AtypeConfig, provider: &str) {
    let own = |values: &HashMap<String, String>| {
        values
            .get(provider)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    if let Some(url) = own(&cfg.llm_fallback_base_urls) {
        if let Some(saved) = settings
            .post_process_provider_mut(provider)
            .filter(|p| address_editable(p))
        {
            saved.base_url = url;
            settings.post_process_api_keys.remove(provider);
        }
    }
    if let Some(key) = own(&cfg.llm_fallback_api_keys) {
        settings
            .post_process_api_keys
            .insert(provider.to_string(), key);
    }
}

/// The main model a reversed order was decided for. Picking another one puts
/// the normal order back.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MainModel {
    provider: String,
    model: String,
    url: String,
}

impl MainModel {
    fn of(settings: &AppSettings) -> Self {
        let provider = settings.active_post_process_provider();
        let id = provider.map(|p| p.id.clone()).unwrap_or_default();
        Self {
            model: settings
                .post_process_models
                .get(&id)
                .cloned()
                .unwrap_or_default(),
            url: provider.map(|p| p.base_url.clone()).unwrap_or_default(),
            provider: id,
        }
    }
}

#[derive(Debug)]
struct Reversed {
    day: NaiveDate,
    main: MainModel,
}

#[derive(Debug, Default)]
struct State {
    /// Set while the fallback is asked first.
    reversed: Option<Reversed>,
    /// The fallback model that took over, not shown yet.
    notice: Option<String>,
}

/// Which model is asked first. Held in memory only, so a restart starts with
/// the main model again and the saved choice is never touched.
#[derive(Debug)]
pub struct Order(Mutex<State>);

/// The running app's order.
pub static ORDER: Order = Order::new();

impl Order {
    pub const fn new() -> Self {
        Self(Mutex::new(State {
            reversed: None,
            notice: None,
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The fallback model while it is the one asked first. A reversal from
    /// another day, another main model or a removed fallback is dropped here.
    pub fn in_use(
        &self,
        settings: &AppSettings,
        cfg: &AtypeConfig,
        today: NaiveDate,
    ) -> Option<String> {
        let mut state = self.state();
        let reversed = state.reversed.as_ref()?;
        let fallback = cfg
            .llm_fallback
            .as_ref()
            .filter(|f| f.select(settings).is_some());
        match fallback {
            Some(f) if reversed.day == today && reversed.main == MainModel::of(settings) => {
                Some(f.model.clone())
            }
            _ => {
                *state = State::default();
                None
            }
        }
    }

    /// Ask the main model first again.
    pub fn use_main(&self) {
        *self.state() = State::default();
    }

    fn reverse(&self, settings: &AppSettings, today: NaiveDate, fallback: &AppSettings) {
        let mut state = self.state();
        state.reversed = Some(Reversed {
            day: today,
            main: MainModel::of(settings),
        });
        state.notice = Some(MainModel::of(fallback).model);
    }

    /// The model to announce as the one that took over, once.
    pub fn take_notice(&self) -> Option<String> {
        self.state().notice.take()
    }
}

/// The calendar day a reversed order belongs to.
pub fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// Rewrite `text` with the selected model and, when that fails, with the
/// fallback; the other way round while `order` is reversed. `None` means
/// "paste the local text". Every model tried goes to `recorder`.
pub async fn rewrite(
    order: &Order,
    settings: &AppSettings,
    cfg: &AtypeConfig,
    text: &str,
    budget: Duration,
    today: NaiveDate,
    recorder: &Recorder,
) -> Option<String> {
    recorder.begin(settings, budget, text);
    // Each model has its own request parameters.
    let main_fields = settings
        .active_post_process_provider()
        .and_then(|p| cfg.llm_request_fields.used(&p.id));
    let Some(mut fallback) = cfg.llm_fallback.as_ref().and_then(|f| f.select(settings)) else {
        order.use_main();
        let trial = Trial {
            fields: main_fields,
            ..Trial::new(recorder, Role::Main, budget, None)
        };
        return attempt(settings, text, &trial).await.0.ok().flatten();
    };
    let provider = fallback.post_process_provider_id.clone();
    use_own_endpoint(&mut fallback, cfg, &provider);
    // Without text or a prompt no model gets called, so nothing failed.
    if text.trim().is_empty() || !has_prompt(settings) {
        recorder.not_set_up(Role::Main, settings, budget);
        return None;
    }

    let started = Instant::now();
    let limit = main_limit(budget, cfg.llm_main_wait_secs);
    let connect = MAX_CONNECT.min(limit / 2);
    let main_trial = Trial {
        on_timeout: main_timeout(cfg.llm_timeout_stays_on_fallback),
        fields: main_fields,
        ..Trial::new(recorder, Role::Main, limit, Some(connect))
    };
    let fallback_trial = Trial {
        fields: cfg.llm_fallback_request_fields.used(&provider),
        ..Trial::new(recorder, Role::Fallback, budget, None)
    };
    let answered = |which: &str, settings: &AppSettings| {
        info!(
            "Atype: the {which} model answered in {:?} ({})",
            started.elapsed(),
            describe(settings)
        );
    };

    if order.in_use(settings, cfg, today).is_some() {
        if let Ok(backup) = ask(&fallback, text, &fallback_trial).await {
            answered("fallback", &fallback);
            return Some(backup);
        }
        return match ask(settings, text, &main_trial).await {
            Ok(main) => {
                order.use_main();
                answered("main", settings);
                Some(main)
            }
            Err(_) => {
                warn!("Atype: the fallback and main models both failed; pasting the local text");
                None
            }
        };
    }

    let failure = match ask(settings, text, &main_trial).await {
        Ok(main) => {
            answered("main", settings);
            return Some(main);
        }
        Err(failure) => failure,
    };
    let Ok(backup) = ask(&fallback, text, &fallback_trial).await else {
        warn!(
            "Atype: the fallback model failed as well ({}); main model failed; pasting the local text",
            describe(&fallback)
        );
        return None;
    };
    answered("fallback", &fallback);
    if failure == Failure::Down {
        warn!(
            "Atype: the main model is down ({}); asking the fallback first from now on",
            describe(settings)
        );
        order.reverse(settings, today, &fallback);
    }
    Some(backup)
}

/// The main model's limit when a fallback is set. A chosen wait is taken as
/// written, also when it is longer than the call's budget.
fn main_limit(budget: Duration, chosen: Option<u32>) -> Duration {
    match chosen {
        Some(secs) => Duration::from_secs(secs.into()),
        None => MAX_MAIN_WAIT.min(budget * MAIN_SHARE_PERCENT / 100),
    }
}

/// What it says about the main model that it gave no answer within its limit.
/// **The one place that decides whether a slow answer puts the fallback
/// first:** only when the user chose to stay on the fallback (`stays`),
/// whatever the limit; else the next dictation asks the main model again. (An
/// unreachable or failing model is not a timeout and always counts.)
fn main_timeout(stays: bool) -> Failure {
    if stays {
        Failure::Down
    } else {
        Failure::NotDown
    }
}

/// Why a model gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    /// Unreachable, an error status or an empty answer, or a timeout that
    /// [`main_timeout`] counts. It reverses the order.
    Down,
    /// Nothing that says it is down: it is not set up, so it was not asked, or
    /// it was too slow and [`main_timeout`] does not count that. The order
    /// stays.
    NotDown,
}

/// The role and limits of one attempt, and where it is recorded.
struct Trial<'a> {
    recorder: &'a Recorder,
    role: Role,
    limit: Duration,
    connect_timeout: Option<Duration>,
    /// What [`ask`] makes of running into `limit`.
    on_timeout: Failure,
    /// The user's own request parameters for this model.
    fields: Option<Fields>,
}

impl<'a> Trial<'a> {
    fn new(
        recorder: &'a Recorder,
        role: Role,
        limit: Duration,
        connect_timeout: Option<Duration>,
    ) -> Self {
        Self {
            recorder,
            role,
            limit,
            connect_timeout,
            on_timeout: Failure::NotDown,
            fields: None,
        }
    }
}

/// One attempt that must finish within its limit, and whether its answer was
/// cut off.
async fn attempt(
    settings: &AppSettings,
    text: &str,
    trial: &Trial<'_>,
) -> (Result<Option<String>, Elapsed>, bool) {
    let pending = trial.recorder.start(trial.role, settings, trial.limit);
    let mut why = None;
    let exchange = Exchange::new(trial.fields.clone());
    let call = crate::actions::post_process_transcription(
        settings,
        text,
        trial.connect_timeout,
        &exchange,
        &mut why,
    );
    let limit = trial.limit;
    let result = tokio::time::timeout(limit, call)
        .await
        .inspect_err(|_| warn!("Atype: LLM post-processing exceeded {limit:?}"));
    let note = exchange.note();
    pending.noted(&note).finish(failure_of(&result, why));
    (result, note.cut_off)
}

/// What to record about an attempt; `None` when it answered.
fn failure_of(result: &Result<Option<String>, Elapsed>, why: Option<Why>) -> Option<Why> {
    match result {
        Ok(Some(answer)) if !answer.trim().is_empty() => None,
        Ok(Some(_)) => Some((ErrorKind::Unusable, None)),
        Ok(None) => Some(why.unwrap_or((ErrorKind::Unusable, None))),
        // An error status before the time ran out says more than the timeout.
        Err(_) => Some(
            why.filter(|(kind, _)| *kind == ErrorKind::Http)
                .unwrap_or((ErrorKind::Timeout, None)),
        ),
    }
}

/// [`attempt`], with an empty answer counted as a failure and the reason.
async fn ask(settings: &AppSettings, text: &str, trial: &Trial<'_>) -> Result<String, Failure> {
    let main = MainModel::of(settings);
    if main.model.trim().is_empty() {
        trial.recorder.not_set_up(trial.role, settings, trial.limit);
        return Err(Failure::NotDown);
    }
    let api_key = settings.post_process_api_keys.get(&main.provider);
    if crate::actions::proxy_needs_key(
        &main.provider,
        &main.url,
        api_key.map(String::as_str).unwrap_or_default(),
    ) {
        warn!("CLI Proxy URL is outside localhost/private LAN and has no API key");
        trial.recorder.not_set_up(trial.role, settings, trial.limit);
        return Err(Failure::NotDown);
    }
    match attempt(settings, text, trial).await {
        (Ok(answer), cut_off) => answer
            .filter(|answer| !answer.trim().is_empty())
            // A cut-off answer says nothing about the model being down.
            .ok_or(if cut_off {
                Failure::NotDown
            } else {
                Failure::Down
            }),
        (Err(_), _) => Err(trial.on_timeout),
    }
}

fn has_prompt(settings: &AppSettings) -> bool {
    settings.post_process_prompts.iter().any(|p| {
        Some(&p.id) == settings.post_process_selected_prompt_id.as_ref()
            && !p.prompt.trim().is_empty()
    })
}

/// Provider, model and address for the log; never the key.
fn describe(settings: &AppSettings) -> String {
    let Some(provider) = settings.active_post_process_provider() else {
        return "no provider".to_string();
    };
    let model = settings.post_process_models.get(&provider.id);
    format!(
        "provider '{}', model '{}', {}",
        provider.id,
        model.map(String::as_str).unwrap_or_default(),
        crate::llm_client::sanitized_url_for_log(&provider.base_url)
    )
}

/// Whether the recording window keeps room for the mark.
static MARK: AtomicBool = AtomicBool::new(false);

/// Extra height of the recording window in `state` (logical points).
pub fn mark_height(state: &str) -> f64 {
    let session = matches!(
        state,
        "recording" | "streaming" | "transcribing" | "processing"
    );
    if session && MARK.load(Ordering::Relaxed) {
        30.0
    } else {
        0.0
    }
}

/// Tell the recording window whether this session (`rewrites`: it uses the
/// LLM) carries the mark.
pub fn mark_session(app: &AppHandle, rewrites: bool) {
    let cfg = super::config::load(app);
    let in_use = ORDER.in_use(&crate::settings::get_settings(app), &cfg, today());
    let _ = app.emit("atype-llm-mark", mark_window(&cfg, in_use, rewrites));
}

/// The model the mark names now. With a fallback set the window keeps room
/// for the mark even without one: it is sized when the recording starts, and
/// an F1 recording can still become an AI command.
fn mark_window(cfg: &AtypeConfig, in_use: Option<String>, rewrites: bool) -> Option<String> {
    MARK.store(cfg.llm_fallback.is_some(), Ordering::Relaxed);
    in_use.filter(|_| rewrites)
}

/// The one-click switch back (floating window). It touches neither the focus
/// nor a running recording.
pub fn switch_to_main(app: &AppHandle) {
    info!("Atype: asking the main model first again");
    ORDER.use_main();
    let _ = app.emit("atype-llm-mark", None::<String>);
    crate::overlay::dismiss_llm_notice(app);
}

/// The dictation was pasted: show a waiting notice, else hide the window.
pub fn finish_overlay(app: &AppHandle) {
    // A recording that already started keeps the window; the notice waits.
    let recording = app
        .try_state::<std::sync::Arc<crate::managers::audio::AudioRecordingManager>>()
        .is_some_and(|rm| rm.is_recording());
    match (!recording).then(|| ORDER.take_notice()).flatten() {
        Some(model) => crate::overlay::show_llm_notice(app, &model),
        None => crate::overlay::hide_recording_overlay(app),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atype::attempts::{CallPath, LlmAttempt};
    use crate::atype::commands::fallback_models;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    const BUDGET: Duration = Duration::from_millis(1500);
    const TEXT: &str = "明天下午三點開會";

    /// What the mock server does with a request.
    #[derive(Clone, Copy)]
    enum Reply {
        Text(&'static str),
        Slow(Duration, &'static str),
        Status(u16),
        Hang,
        /// 400 for a request with any of these names, naming it; else an answer
        /// after the given time.
        Refusing(&'static [&'static str], Duration),
        /// The same refusal, and this status for a request without the names.
        RefusingThen(&'static [&'static str], u16),
        /// An answer cut off at the length limit.
        Cut(&'static str),
    }
    use Reply::*;

    #[derive(Clone, Debug)]
    struct Seen {
        path: String,
        authorization: Option<String>,
        body: serde_json::Value,
    }

    /// An OpenAI-compatible server on localhost that answers by model name.
    struct Server {
        url: String,
        seen: Arc<Mutex<Vec<Seen>>>,
        replies: Arc<Mutex<Vec<(&'static str, Reply)>>>,
    }

    impl Server {
        async fn start(replies: &[(&'static str, Reply)]) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let replies = Arc::new(Mutex::new(replies.to_vec()));
            let (log, answers) = (seen.clone(), replies.clone());
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(serve(stream, log.clone(), answers.clone()));
                }
            });
            Self { url, seen, replies }
        }

        fn set(&self, replies: &[(&'static str, Reply)]) {
            *self.replies.lock().unwrap() = replies.to_vec();
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }

        /// The models asked so far, in order.
        fn models(&self) -> Vec<String> {
            self.seen()
                .iter()
                .map(|r| r.body["model"].as_str().unwrap().to_string())
                .collect()
        }
    }

    async fn serve(
        mut stream: TcpStream,
        seen: Arc<Mutex<Vec<Seen>>>,
        replies: Arc<Mutex<Vec<(&'static str, Reply)>>>,
    ) {
        let mut data = Vec::new();
        let (head, body) = loop {
            let mut chunk = [0_u8; 4096];
            let n = stream.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                return;
            }
            data.extend_from_slice(&chunk[..n]);
            let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&data[..end]).to_string();
            let length: usize = header(&head, "content-length").map_or(0, |n| n.parse().unwrap());
            if data.len() >= end + 4 + length {
                break (head, data[end + 4..end + 4 + length].to_vec());
            }
        };
        let body: serde_json::Value = if body.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        };
        let path = head.split(' ').nth(1).unwrap().to_string();
        let reply = replies
            .lock()
            .unwrap()
            .iter()
            .find(|(model, _)| body["model"] == *model)
            .map_or(Status(404), |(_, reply)| *reply);
        let lists_models = path.ends_with("/models");
        seen.lock().unwrap().push(Seen {
            path,
            authorization: header(&head, "authorization"),
            body,
        });
        let completion = |text: &str| {
            serde_json::json!({ "choices": [{ "message": { "content": text } }] }).to_string()
        };
        let refused = match reply {
            Refusing(names, _) | RefusingThen(names, _) => {
                let sent = &seen.lock().unwrap().last().unwrap().body.clone();
                names
                    .iter()
                    .find(|name| sent.get(**name).is_some())
                    .copied()
            }
            _ => None,
        };
        let no = |name: &str| {
            serde_json::json!({ "error": {
                "type": "invalid_request_error",
                "message": format!("Unknown {name} near PRIVATE words"),
            } })
            .to_string()
        };
        let (status, body) = match reply {
            _ if lists_models => (200, r#"{"data":[{"id":"small"}]}"#.to_string()),
            RefusingThen(_, status) => match refused {
                Some(name) => (400, no(name)),
                None => (status, "{}".to_string()),
            },
            Refusing(_, delay) => match refused {
                Some(name) => (400, no(name)),
                None => {
                    tokio::time::sleep(delay).await;
                    (200, completion("accepted"))
                }
            },
            Cut(text) => (
                200,
                serde_json::json!({ "choices": [{
                    "message": { "content": text },
                    "finish_reason": "length",
                }] })
                .to_string(),
            ),
            Hang => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return;
            }
            Status(code) => (code, r#"{"error":{"type":"upstream_error"}}"#.to_string()),
            Text(text) => (200, completion(text)),
            Slow(delay, text) => {
                tokio::time::sleep(delay).await;
                (200, completion(text))
            }
        };
        let response = format!(
            "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
    }

    fn header(head: &str, name: &str) -> Option<String> {
        head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
    }

    /// Settings with `provider` at `url` selected and `model` as its model.
    fn settings(provider: &str, url: &str, model: &str) -> AppSettings {
        let mut settings = AppSettings {
            post_process_provider_id: provider.to_string(),
            ..AppSettings::default()
        };
        set_url(&mut settings, provider, url);
        settings
            .post_process_models
            .insert(provider.to_string(), model.to_string());
        settings
    }

    fn set_url(settings: &mut AppSettings, provider: &str, url: &str) {
        settings
            .post_process_provider_mut(provider)
            .unwrap()
            .base_url = url.to_string();
    }

    fn fallback(provider: &str, model: &str) -> LlmFallback {
        LlmFallback {
            provider_id: provider.to_string(),
            model: model.to_string(),
        }
    }

    /// A localhost address nothing listens on.
    async fn closed_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}/v1", listener.local_addr().unwrap())
    }

    fn config(backup: Option<&LlmFallback>) -> AtypeConfig {
        AtypeConfig {
            llm_fallback: backup.cloned(),
            ..AtypeConfig::default()
        }
    }

    fn rec() -> Recorder {
        Recorder::new(CallPath::Command)
    }

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
    }

    /// One dictation in a freshly started app.
    async fn run(settings: &AppSettings, backup: Option<&LlmFallback>) -> Option<String> {
        dictate(&Order::new(), settings, backup, day(26)).await
    }

    /// One dictation of a running app, on the given day.
    async fn dictate(
        order: &Order,
        settings: &AppSettings,
        backup: Option<&LlmFallback>,
        today: NaiveDate,
    ) -> Option<String> {
        let recorder = Recorder::new(CallPath::Command);
        rewrite(
            order,
            settings,
            &config(backup),
            TEXT,
            BUDGET,
            today,
            &recorder,
        )
        .await
    }

    const BIG_DOWN: &[(&str, Reply)] = &[("big", Status(502)), ("small", Text("from small"))];
    const BOTH_UP: &[(&str, Reply)] = &[("big", Text("from big")), ("small", Text("from small"))];

    /// An app whose main model has just failed once, with the server healthy
    /// again since.
    async fn reversed() -> (Server, AppSettings, LlmFallback, Order) {
        let server = Server::start(BIG_DOWN).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let order = Order::new();
        dictate(&order, &settings, Some(&backup), day(26)).await;
        server.set(BOTH_UP);
        server.seen.lock().unwrap().clear();
        (server, settings, backup, order)
    }

    #[tokio::test]
    async fn main_answers_and_the_fallback_is_not_called() {
        let server = Server::start(&[("big", Text("from big")), ("small", Text("no"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        for _ in 0..2 {
            let text = run(&settings, Some(&backup)).await;
            assert_eq!(text.as_deref(), Some("from big"));
        }
        assert_eq!(server.models(), ["big", "big"]);
    }

    #[tokio::test]
    async fn an_error_status_uses_the_other_model_on_the_same_address() {
        for status in [400, 401, 404, 429, 500, 502, 503] {
            let server =
                Server::start(&[("big", Status(status)), ("small", Text("from small"))]).await;
            let settings = settings("cliproxy", &server.url, "big");
            let started = Instant::now();
            let text = run(&settings, Some(&fallback("cliproxy", "small"))).await;
            assert_eq!(text.as_deref(), Some("from small"), "status {status}");
            // A 400 is first tried again without the no-thinking field.
            let asked: &[&str] = if status == 400 {
                &["big", "big", "small"]
            } else {
                &["big", "small"]
            };
            assert_eq!(server.models(), asked, "status {status}");
            assert!(started.elapsed() < BUDGET);
        }
    }

    #[tokio::test]
    async fn a_refused_connection_uses_the_fallback() {
        let server = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", &closed_url().await, "big");
        set_url(&mut settings, "custom", &server.url);
        let started = Instant::now();
        let text = run(&settings, Some(&fallback("custom", "small"))).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert!(started.elapsed() < BUDGET);
    }

    #[tokio::test]
    async fn an_unknown_host_uses_the_fallback() {
        let server = Server::start(&[("small", Text("from small"))]).await;
        // `.invalid` never resolves (RFC 2606).
        let mut settings = settings("custom", "http://atype-test.invalid/v1", "big");
        set_url(&mut settings, "cliproxy", &server.url);
        let started = Instant::now();
        let text = run(&settings, Some(&fallback("cliproxy", "small"))).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert!(started.elapsed() < BUDGET);
    }

    /// A host that takes the connection but never finishes it (here: no TLS
    /// answer) is given up at the connect timeout, not at the whole share.
    #[tokio::test]
    async fn a_connection_that_never_completes_is_given_up_early() {
        let silent = Server::start(&[]).await;
        let server = Server::start(&[("small", Text("from small"))]).await;
        let stuck = silent.url.replace("http://", "https://");
        let mut settings = settings("cliproxy", &stuck, "big");
        set_url(&mut settings, "custom", &server.url);
        let started = Instant::now();
        let text = run(&settings, Some(&fallback("custom", "small"))).await;
        let took = started.elapsed();
        assert_eq!(text.as_deref(), Some("from small"));
        assert!(took < BUDGET * MAIN_SHARE_PERCENT / 100, "{took:?}");
    }

    /// The fallback needs longer than what the main model left of one budget.
    #[tokio::test]
    async fn a_hanging_main_leaves_the_fallback_a_full_budget() {
        let share = BUDGET * MAIN_SHARE_PERCENT / 100;
        let delay = BUDGET * 3 / 5;
        let server = Server::start(&[("big", Hang), ("small", Slow(delay, "from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let started = Instant::now();
        let text = run(&settings, Some(&fallback("cliproxy", "small"))).await;
        let took = started.elapsed();
        assert_eq!(text.as_deref(), Some("from small"));
        assert!(took >= share + delay, "{took:?}");
        assert!(took < share + BUDGET, "{took:?}");
    }

    #[tokio::test]
    async fn both_hanging_ends_with_the_local_text_after_both_limits() {
        let server = Server::start(&[("big", Hang), ("small", Hang)]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let longest = BUDGET * (100 + MAIN_SHARE_PERCENT) / 100;
        let started = Instant::now();
        let text = run(&settings, Some(&fallback("cliproxy", "small"))).await;
        let took = started.elapsed();
        assert_eq!(text, None);
        assert!(took >= longest, "{took:?}");
        assert!(took < longest + Duration::from_millis(300), "{took:?}");
        assert_eq!(server.models(), ["big", "small"]);
    }

    #[tokio::test]
    async fn both_failing_ends_with_the_local_text() {
        let server = Server::start(&[("big", Status(502)), ("small", Status(500))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let text = run(&settings, Some(&fallback("cliproxy", "small"))).await;
        assert_eq!(text, None);
        assert_eq!(server.models(), ["big", "small"]);
    }

    #[tokio::test]
    async fn a_failed_main_model_puts_the_fallback_first_and_says_so_once() {
        let server = Server::start(BIG_DOWN).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let cfg = config(Some(&backup));
        let order = Order::new();
        assert_eq!(order.in_use(&settings, &cfg, day(26)), None);

        let text = dictate(&order, &settings, Some(&backup), day(26)).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(
            order.in_use(&settings, &cfg, day(26)).as_deref(),
            Some("small")
        );
        assert_eq!(order.take_notice().as_deref(), Some("small"));

        // The main model is back, but it is not asked and nothing is repeated.
        server.set(BOTH_UP);
        let text = dictate(&order, &settings, Some(&backup), day(26)).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(server.models(), ["big", "small", "small"]);
        assert_eq!(order.take_notice(), None);
    }

    #[tokio::test]
    async fn switching_back_asks_the_main_model_at_once() {
        let (server, settings, backup, order) = reversed().await;
        // Clicked while the next dictation is still recording.
        order.use_main();
        assert_eq!(order.take_notice(), None);
        let text = dictate(&order, &settings, Some(&backup), day(26)).await;
        assert_eq!(text.as_deref(), Some("from big"));
        assert_eq!(server.models(), ["big"]);
    }

    #[tokio::test]
    async fn a_restart_or_a_new_day_asks_the_main_model_first_again() {
        let (server, settings, backup, order) = reversed().await;
        let cfg = config(Some(&backup));
        let text = dictate(&Order::new(), &settings, Some(&backup), day(26)).await;
        assert_eq!(text.as_deref(), Some("from big"), "restart");

        assert!(order.in_use(&settings, &cfg, day(26)).is_some());
        let text = dictate(&order, &settings, Some(&backup), day(27)).await;
        assert_eq!(text.as_deref(), Some("from big"), "next day");
        assert_eq!(order.in_use(&settings, &cfg, day(27)), None);
        assert_eq!(server.models(), ["big", "big"]);
    }

    #[tokio::test]
    async fn another_main_model_or_no_fallback_puts_the_normal_order_back() {
        let (server, mut settings, backup, order) = reversed().await;
        settings
            .post_process_models
            .insert("cliproxy".to_string(), "big2".to_string());
        server.set(&[("big2", Text("from big2"))]);
        let text = dictate(&order, &settings, Some(&backup), day(26)).await;
        assert_eq!(text.as_deref(), Some("from big2"));

        let (_server, settings, _, order) = reversed().await;
        assert_eq!(order.in_use(&settings, &config(None), day(26)), None);
    }

    #[tokio::test]
    async fn while_reversed_a_failing_fallback_tries_the_main_model_once() {
        let (server, settings, backup, order) = reversed().await;
        server.set(&[("big", Text("from big")), ("small", Status(502))]);
        let text = dictate(&order, &settings, Some(&backup), day(26)).await;
        assert_eq!(text.as_deref(), Some("from big"));
        assert_eq!(server.models(), ["small", "big"]);
        // The main model answered there, so it goes first again.
        assert_eq!(
            order.in_use(&settings, &config(Some(&backup)), day(26)),
            None
        );
    }

    #[tokio::test]
    async fn while_reversed_both_failing_pastes_the_local_text_and_stays_reversed() {
        let (server, settings, backup, order) = reversed().await;
        server.set(&[("big", Hang), ("small", Status(500))]);
        let started = Instant::now();
        let text = dictate(&order, &settings, Some(&backup), day(26)).await;
        let took = started.elapsed();
        assert_eq!(text, None);
        assert!(took >= main_limit(BUDGET, None), "{took:?}");
        assert!(took < BUDGET, "{took:?}");
        assert_eq!(server.models(), ["small", "big"]);
        assert!(order
            .in_use(&settings, &config(Some(&backup)), day(26))
            .is_some());
    }

    #[tokio::test]
    async fn both_failing_at_first_reverses_nothing() {
        let server = Server::start(&[("big", Status(502)), ("small", Status(500))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let order = Order::new();
        assert_eq!(
            dictate(&order, &settings, Some(&backup), day(26)).await,
            None
        );
        assert_eq!(
            order.in_use(&settings, &config(Some(&backup)), day(26)),
            None
        );
        assert_eq!(order.take_notice(), None);
    }

    /// Unreachable, a connection that never completes, an error status (a
    /// refused key is one) and an empty answer.
    #[tokio::test]
    async fn a_hard_failure_reverses_the_order() {
        let server = Server::start(&[
            ("refused", Status(401)),
            ("empty", Text(" ")),
            ("small", Text("from small")),
        ])
        .await;
        let silent = Server::start(&[]).await;
        let stuck = silent.url.replace("http://", "https://");
        let closed = closed_url().await;
        for (url, model) in [
            (&closed, "big"),
            (&stuck, "big"),
            (&server.url, "refused"),
            (&server.url, "empty"),
        ] {
            let mut settings = settings("cliproxy", url, model);
            set_url(&mut settings, "custom", &server.url);
            let backup = fallback("custom", "small");
            let order = Order::new();
            let text = dictate(&order, &settings, Some(&backup), day(26)).await;
            assert_eq!(text.as_deref(), Some("from small"), "{url} {model}");
            assert_eq!(order.take_notice().as_deref(), Some("small"));
            assert!(order
                .in_use(&settings, &config(Some(&backup)), day(26))
                .is_some());
        }
    }

    /// A public proxy address without a key is never called.
    #[tokio::test]
    async fn a_missing_proxy_key_uses_the_fallback_and_reverses_nothing() {
        let other = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", "http://proxy.invalid/v1", "big");
        set_url(&mut settings, "custom", &other.url);
        let backup = fallback("custom", "small");
        let order = Order::new();
        let text = dictate(&order, &settings, Some(&backup), day(26)).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(order.take_notice(), None);
        assert_eq!(
            order.in_use(&settings, &config(Some(&backup)), day(26)),
            None
        );
    }

    /// An endpoint that serves only some networks can answer 403 outside them.
    #[tokio::test]
    async fn a_forbidden_answer_counts_as_down() {
        let server = Server::start(&[("big", Status(403)), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let order = Order::new();
        dictate(&order, &settings, Some(&backup), day(26)).await;
        assert!(order
            .in_use(&settings, &config(Some(&backup)), day(26))
            .is_some());
    }

    #[tokio::test]
    async fn a_main_model_that_is_not_picked_reverses_nothing() {
        let server = Server::start(&[("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "");
        let backup = fallback("cliproxy", "small");
        let order = Order::new();
        let text = dictate(&order, &settings, Some(&backup), day(26)).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(order.take_notice(), None);
        assert_eq!(
            order.in_use(&settings, &config(Some(&backup)), day(26)),
            None
        );
    }

    #[test]
    fn the_main_model_waits_four_seconds_at_most() {
        let secs = Duration::from_secs_f32;
        assert_eq!(main_limit(secs(12.0), None), secs(4.0));
        assert_eq!(main_limit(secs(30.0), None), secs(4.0));
        assert_eq!(main_limit(secs(2.5), None), secs(1.5));
    }

    /// The window is sized when the recording starts, so an F1 recording that
    /// becomes an AI command must already have room for the mark.
    #[test]
    fn a_session_that_can_become_a_command_has_room_for_the_mark() {
        let cfg = config(Some(&fallback("cliproxy", "small")));
        let in_use = Some("small".to_string());
        assert_eq!(mark_window(&cfg, in_use.clone(), false), None);
        assert_eq!(mark_height("recording"), 30.0);
        assert_eq!(mark_height("streaming"), 30.0);
        assert_eq!(mark_window(&cfg, in_use, true).as_deref(), Some("small"));
        assert_eq!(mark_height("recording"), 30.0);
        assert_eq!(mark_window(&config(None), None, true), None);
        assert_eq!(mark_height("recording"), 0.0);
    }

    #[tokio::test]
    async fn an_empty_answer_counts_as_a_failure() {
        let server = Server::start(&[("big", Text(" ")), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let text = run(&settings, Some(&fallback("cliproxy", "small"))).await;
        assert_eq!(text.as_deref(), Some("from small"));
    }

    #[tokio::test]
    async fn a_cancelled_dictation_calls_no_fallback() {
        let server = Server::start(&[("big", Hang), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let order = Order::new();
        // Cancelling drops the call (`complete_unless_cancelled`).
        let cancelled = tokio::time::timeout(
            Duration::from_millis(300),
            dictate(&order, &settings, Some(&backup), day(26)),
        )
        .await;
        assert!(cancelled.is_err());
        assert_eq!(server.models(), ["big"]);
        assert_eq!(order.take_notice(), None);
        assert_eq!(
            order.in_use(&settings, &config(Some(&backup)), day(26)),
            None
        );
    }

    #[tokio::test]
    async fn nothing_to_rewrite_calls_nothing() {
        let server = Server::start(&[]).await;
        let mut settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let text = rewrite(
            &Order::new(),
            &settings,
            &config(Some(&backup)),
            " ",
            BUDGET,
            day(26),
            &rec(),
        )
        .await;
        assert_eq!(text, None);
        settings.post_process_selected_prompt_id = None;
        assert_eq!(run(&settings, Some(&backup)).await, None);
        assert!(server.models().is_empty());
    }

    #[tokio::test]
    async fn without_a_fallback_there_is_one_attempt_with_the_whole_budget() {
        let server = Server::start(&[("big", Status(502))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        assert_eq!(run(&settings, None).await, None);
        // A fallback without a model is not set up yet, so it is off too.
        let unfinished = fallback("cliproxy", "");
        assert_eq!(run(&settings, Some(&unfinished)).await, None);
        // The next call asks the same model again.
        server.set(&[("big", Text("from big"))]);
        let text = run(&settings, None).await;
        assert_eq!(text.as_deref(), Some("from big"));
        assert_eq!(server.models(), ["big", "big", "big"]);

        let prompt = &settings
            .post_process_prompts
            .iter()
            .find(|p| Some(&p.id) == settings.post_process_selected_prompt_id.as_ref())
            .unwrap()
            .prompt;
        let expected = serde_json::json!({
            "model": "big",
            "messages": [{ "role": "user", "content": prompt.replace("${output}", TEXT) }],
            "stream": false,
            "reasoning_effort": "none",
        });
        assert!(server.seen().iter().all(|r| r.body == expected));

        server.set(&[("big", Hang)]);
        let started = Instant::now();
        assert_eq!(run(&settings, None).await, None);
        assert!(started.elapsed() >= BUDGET);
    }

    /// A custom address, as main and as fallback: the path under it, the key
    /// stored for that provider, the model and the dictated text.
    #[tokio::test]
    async fn a_custom_address_gets_the_right_request() {
        for provider in ["cliproxy", "custom"] {
            for suffix in ["", "/"] {
                let server =
                    Server::start(&[("big", Status(503)), ("small", Text("from small"))]).await;
                let mut settings = settings(provider, &format!("{}{suffix}", server.url), "big");
                settings
                    .post_process_api_keys
                    .insert(provider.to_string(), "test-key".to_string());
                let text = run(&settings, Some(&fallback(provider, "small"))).await;
                assert_eq!(text.as_deref(), Some("from small"));
                assert_eq!(server.models(), ["big", "small"]);
                for request in server.seen() {
                    assert_eq!(request.path, "/v1/chat/completions");
                    assert_eq!(request.authorization.as_deref(), Some("Bearer test-key"));
                    let message = request.body["messages"][0]["content"].as_str().unwrap();
                    assert!(message.contains(TEXT));
                }
            }
        }
    }

    #[tokio::test]
    async fn main_and_fallback_are_both_asked_not_to_think() {
        let server = Server::start(BIG_DOWN).await;
        let settings = settings("cliproxy", &server.url, "big");
        let text = run(&settings, Some(&fallback("cliproxy", "small"))).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert!(server.models().contains(&"big".to_string()));
        assert!(server
            .seen()
            .iter()
            .all(|r| r.body["reasoning_effort"] == "none"));
    }

    #[tokio::test]
    async fn each_provider_gets_its_own_key() {
        let main = Server::start(&[("big", Status(502))]).await;
        let other = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", &main.url, "big");
        set_url(&mut settings, "custom", &other.url);
        settings
            .post_process_api_keys
            .insert("cliproxy".to_string(), "main-key".to_string());
        let text = run(&settings, Some(&fallback("custom", "small"))).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(
            main.seen()[0].authorization.as_deref(),
            Some("Bearer main-key")
        );
        assert_eq!(other.seen()[0].authorization, None);
    }

    fn set_key(settings: &mut AppSettings, provider: &str, key: &str) {
        settings
            .post_process_api_keys
            .insert(provider.to_string(), key.to_string());
    }

    /// `backup` with its own key for some providers.
    fn config_with_keys(backup: &LlmFallback, keys: &[(&str, &str)]) -> AtypeConfig {
        let mut cfg = config(Some(backup));
        for (provider, key) in keys {
            cfg.llm_fallback_api_keys
                .insert(provider.to_string(), key.to_string());
        }
        cfg
    }

    /// The model and key of every request.
    fn keys(server: &Server) -> Vec<(String, Option<String>)> {
        server
            .seen()
            .into_iter()
            .map(|r| {
                (
                    r.body["model"].as_str().unwrap().to_string(),
                    r.authorization,
                )
            })
            .collect()
    }

    fn sent(model: &str, key: &str) -> (String, Option<String>) {
        (model.to_string(), Some(format!("Bearer {key}")))
    }

    /// One provider and address, two keys, in both orders.
    #[tokio::test]
    async fn the_fallback_key_never_reaches_the_main_model() {
        let server = Server::start(BIG_DOWN).await;
        let mut settings = settings("cliproxy", &server.url, "big");
        set_key(&mut settings, "cliproxy", "main-key");
        let cfg = config_with_keys(
            &fallback("cliproxy", "small"),
            &[("cliproxy", "fallback-key")],
        );
        let order = Order::new();
        for _ in 0..2 {
            let text = rewrite(&order, &settings, &cfg, TEXT, BUDGET, day(26), &rec()).await;
            assert_eq!(text.as_deref(), Some("from small"));
        }
        // Reversed: the fallback fails, so the main model is tried again.
        server.set(&[("big", Text("from big")), ("small", Status(401))]);
        let text = rewrite(&order, &settings, &cfg, TEXT, BUDGET, day(26), &rec()).await;
        assert_eq!(text.as_deref(), Some("from big"));
        assert_eq!(
            keys(&server),
            [
                sent("big", "main-key"),
                sent("small", "fallback-key"),
                sent("small", "fallback-key"),
                sent("small", "fallback-key"),
                sent("big", "main-key"),
            ]
        );
        assert_eq!(settings.post_process_api_keys["cliproxy"], "main-key");
    }

    #[tokio::test]
    async fn another_provider_takes_the_fallback_key() {
        let main = Server::start(&[("big", Status(502))]).await;
        let other = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", &main.url, "big");
        set_url(&mut settings, "custom", &other.url);
        set_key(&mut settings, "cliproxy", "main-key");
        set_key(&mut settings, "custom", "saved-key");
        let backup = fallback("custom", "small");
        let cfg = config_with_keys(&backup, &[("custom", "fallback-key")]);
        rewrite(
            &Order::new(),
            &settings,
            &cfg,
            TEXT,
            BUDGET,
            day(26),
            &rec(),
        )
        .await;
        assert_eq!(keys(&main), [sent("big", "main-key")]);
        assert_eq!(keys(&other), [sent("small", "fallback-key")]);
    }

    #[tokio::test]
    async fn an_empty_fallback_key_means_the_saved_one() {
        let server = Server::start(BIG_DOWN).await;
        let mut settings = settings("cliproxy", &server.url, "big");
        set_key(&mut settings, "cliproxy", "saved-key");
        let backup = fallback("cliproxy", "small");
        let cfg = config_with_keys(&backup, &[("cliproxy", "  ")]);
        rewrite(
            &Order::new(),
            &settings,
            &cfg,
            TEXT,
            BUDGET,
            day(26),
            &rec(),
        )
        .await;
        assert_eq!(
            keys(&server),
            [sent("big", "saved-key"), sent("small", "saved-key")]
        );
    }

    /// Keys are per provider: another one never gets the first one's.
    #[tokio::test]
    async fn changing_the_fallback_provider_leaves_the_key_behind() {
        let main = Server::start(&[("big", Status(502))]).await;
        let other = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", &main.url, "big");
        set_url(&mut settings, "custom", &other.url);
        set_url(&mut settings, "gemini", &other.url);
        set_key(&mut settings, "gemini", "saved-key");
        let own = [("cliproxy", "fallback-key")];
        for provider in ["custom", "gemini"] {
            let cfg = config_with_keys(&fallback(provider, "small"), &own);
            rewrite(
                &Order::new(),
                &settings,
                &cfg,
                TEXT,
                BUDGET,
                day(26),
                &rec(),
            )
            .await;
        }
        assert_eq!(
            keys(&other),
            [("small".to_string(), None), sent("small", "saved-key")]
        );
    }

    #[tokio::test]
    async fn the_fallback_model_list_is_asked_with_the_fallback_key() {
        let server = Server::start(&[]).await;
        let mut settings = settings("cliproxy", &server.url, "big");
        set_key(&mut settings, "cliproxy", "main-key");
        let backup = fallback("cliproxy", "small");
        for own in [vec![("cliproxy", "fallback-key")], vec![]] {
            let cfg = config_with_keys(&backup, &own);
            let models = fallback_models(settings.clone(), &cfg, "cliproxy").await;
            assert_eq!(models, Ok(vec!["small".to_string()]));
        }
        let seen: Vec<_> = server
            .seen()
            .into_iter()
            .map(|r| (r.path, r.authorization.unwrap()))
            .collect();
        let asked = |key: &str| ("/v1/models".to_string(), format!("Bearer {key}"));
        assert_eq!(seen, [asked("fallback-key"), asked("main-key")]);
    }

    /// A public proxy address is called once the fallback has its own key.
    #[tokio::test]
    async fn the_fallback_key_opens_a_public_proxy_address() {
        let main = Server::start(&[("big", Status(502))]).await;
        let mut settings = settings("custom", &main.url, "big");
        // `.invalid` never resolves (RFC 2606).
        set_url(&mut settings, "cliproxy", "http://proxy.invalid/v1");
        let backup = fallback("cliproxy", "small");

        let mut selected = backup.select(&settings).unwrap();
        let cfg = config_with_keys(&backup, &[("cliproxy", "fallback-key")]);
        use_own_endpoint(&mut selected, &cfg, "cliproxy");
        // It was sent and could not connect, instead of being held back.
        assert_eq!(
            ask(
                &selected,
                TEXT,
                &Trial::new(&rec(), Role::Main, BUDGET, None)
            )
            .await,
            Err(Failure::Down)
        );
        let listed = fallback_models(settings.clone(), &config(Some(&backup)), "cliproxy").await;
        assert!(listed.unwrap_err().starts_with("API key is required"));
    }

    /// `cfg` with the fallback's own address for `provider`.
    fn own_url(mut cfg: AtypeConfig, provider: &str, url: &str) -> AtypeConfig {
        cfg.llm_fallback_base_urls
            .insert(provider.to_string(), url.to_string());
        cfg
    }

    /// One provider, two addresses with a server each, two keys.
    #[tokio::test]
    async fn the_fallback_address_gets_only_the_fallback_key() {
        let main = Server::start(&[("big", Status(502))]).await;
        let other = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", &main.url, "big");
        set_key(&mut settings, "cliproxy", "main-key");
        let backup = fallback("cliproxy", "small");
        let cfg = config_with_keys(&backup, &[("cliproxy", "fallback-key")]);
        let cfg = own_url(cfg, "cliproxy", &other.url);
        let order = Order::new();
        let text = rewrite(&order, &settings, &cfg, TEXT, BUDGET, day(26), &rec()).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(keys(&main), [sent("big", "main-key")]);
        assert_eq!(keys(&other), [sent("small", "fallback-key")]);
        // The main model's address is untouched.
        assert_eq!(
            settings.post_process_provider("cliproxy").unwrap().base_url,
            main.url
        );
    }

    #[tokio::test]
    async fn the_saved_key_is_not_sent_to_the_fallback_address() {
        let main = Server::start(&[("big", Status(502))]).await;
        let other = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", &main.url, "big");
        set_key(&mut settings, "cliproxy", "main-key");
        let cfg = own_url(
            config(Some(&fallback("cliproxy", "small"))),
            "cliproxy",
            &other.url,
        );
        let text = rewrite(
            &Order::new(),
            &settings,
            &cfg,
            TEXT,
            BUDGET,
            day(26),
            &rec(),
        )
        .await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(keys(&other), [("small".to_string(), None)]);

        let listed = fallback_models(settings.clone(), &cfg, "cliproxy").await;
        assert_eq!(listed, Ok(vec!["small".to_string()]));
        let list = other.seen().pop().unwrap();
        assert_eq!(
            (list.path.as_str(), list.authorization),
            ("/v1/models", None)
        );
        assert_eq!(main.models(), ["big"]);
    }

    /// An empty field, and an address for another provider or for one that
    /// cannot be edited, leave the saved address and key.
    #[tokio::test]
    async fn the_fallback_address_is_per_provider_and_optional() {
        let saved = Server::start(BIG_DOWN).await;
        let other = Server::start(&[]).await;
        let mut settings = settings("cliproxy", &saved.url, "big");
        set_url(&mut settings, "gemini", &saved.url);
        set_key(&mut settings, "cliproxy", "main-key");
        set_key(&mut settings, "gemini", "saved-key");
        for (provider, address_of, url) in [
            ("cliproxy", "cliproxy", "  "),
            ("cliproxy", "custom", other.url.as_str()),
            ("gemini", "gemini", other.url.as_str()),
        ] {
            let cfg = own_url(config(Some(&fallback(provider, "small"))), address_of, url);
            let text = rewrite(
                &Order::new(),
                &settings,
                &cfg,
                TEXT,
                BUDGET,
                day(26),
                &rec(),
            )
            .await;
            assert_eq!(
                text.as_deref(),
                Some("from small"),
                "{provider} {address_of}"
            );
        }
        assert!(other.seen().is_empty());
        assert_eq!(
            keys(&saved),
            [
                sent("big", "main-key"),
                sent("small", "main-key"),
                sent("big", "main-key"),
                sent("small", "main-key"),
                sent("big", "main-key"),
                sent("small", "saved-key"),
            ]
        );
    }

    /// The rule for a public proxy address judges the fallback's own one.
    #[tokio::test]
    async fn a_public_fallback_address_needs_the_fallback_key() {
        let main = Server::start(&[("big", Status(502))]).await;
        let mut settings = settings("cliproxy", &main.url, "big");
        set_key(&mut settings, "cliproxy", "main-key");
        let backup = fallback("cliproxy", "small");
        // `.invalid` never resolves (RFC 2606).
        let cfg = own_url(config(Some(&backup)), "cliproxy", "http://proxy.invalid/v1");
        let mut selected = backup.select(&settings).unwrap();
        use_own_endpoint(&mut selected, &cfg, "cliproxy");
        assert_eq!(
            ask(
                &selected,
                TEXT,
                &Trial::new(&rec(), Role::Main, BUDGET, None)
            )
            .await,
            Err(Failure::NotDown)
        );
        let listed = fallback_models(settings, &cfg, "cliproxy").await;
        assert!(listed.unwrap_err().starts_with("API key is required"));
    }

    #[test]
    fn debug_output_redacts_the_fallback_keys() {
        let cfg = config_with_keys(
            &fallback("cliproxy", "small"),
            &[("cliproxy", "fallback-key")],
        );
        let out = format!("{cfg:?}");
        assert!(!out.contains("fallback-key"), "{out}");
        assert!(out.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn a_public_proxy_address_without_a_key_is_refused_as_fallback_too() {
        let main = Server::start(&[("big", Status(502))]).await;
        let mut settings = settings("custom", &main.url, "big");
        set_url(&mut settings, "cliproxy", "http://proxy.invalid/v1");
        let started = Instant::now();
        let selected = fallback("cliproxy", "small").select(&settings).unwrap();
        assert_eq!(
            ask(
                &selected,
                TEXT,
                &Trial::new(&rec(), Role::Main, BUDGET, None)
            )
            .await,
            Err(Failure::NotDown)
        );
        // Refused before any lookup or connection.
        assert!(started.elapsed() < Duration::from_millis(50));
        let text = run(&settings, Some(&fallback("cliproxy", "small"))).await;
        assert_eq!(text, None);
        assert_eq!(main.models(), ["big"]);
    }

    #[test]
    fn only_known_http_providers_can_be_a_fallback() {
        let settings = AppSettings::default();
        assert!(fallback("nobody", "m").checked(&settings).is_err());
        assert!(fallback(APPLE_INTELLIGENCE_PROVIDER_ID, "m")
            .checked(&settings)
            .is_err());
        assert_eq!(
            fallback("cliproxy", " small ").checked(&settings),
            Ok(fallback("cliproxy", "small"))
        );
        assert!(fallback("cliproxy", " ").select(&settings).is_none());
    }

    #[test]
    fn an_old_settings_file_loads_with_the_fallback_off() {
        let old = r#"{"zh_post_enabled": true, "llm_timeout_ms": 2500, "live_preview": false}"#;
        let cfg: AtypeConfig = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.llm_fallback, None);
        assert!(cfg.llm_fallback_api_keys.is_empty());
        assert!(cfg.llm_fallback_base_urls.is_empty());
        assert!(!cfg.live_preview);

        let cfg = AtypeConfig {
            llm_fallback: Some(fallback("cliproxy", "small")),
            ..cfg
        };
        let saved = serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<AtypeConfig>(&saved).unwrap(), cfg);
    }

    // A chosen wait for the main model. The clock is paused: see `timed`.

    /// The default time budgets of the main hotkey and the command hotkey.
    const HOTKEYS: [Duration; 2] = [Duration::from_millis(2500), Duration::from_secs(12)];

    const fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// Run `call` and return how long it took on the paused clock. The clock
    /// must not jump by itself (a blocking task holds it), as real sockets look
    /// idle to it: they get a moment of real time, then the clock moves on.
    async fn timed<T>(call: impl std::future::Future<Output = T>) -> (T, Duration) {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let hold = tokio::task::spawn_blocking(move || held.recv());
        let started = tokio::time::Instant::now();
        tokio::pin!(call);
        let output = 'clock: loop {
            for _ in 0..5 {
                tokio::select! {
                    biased;
                    output = &mut call => break 'clock output,
                    () = tokio::task::yield_now() => std::thread::sleep(Duration::from_millis(1)),
                }
            }
            tokio::time::advance(Duration::from_millis(100)).await;
        };
        let took = started.elapsed();
        drop(release);
        let _ = hold.await;
        (output, took)
    }

    /// One dictation with `wait` chosen: the text, the time and the attempts.
    async fn waited(
        order: &Order,
        settings: &AppSettings,
        backup: Option<&LlmFallback>,
        wait: Option<u32>,
        budget: Duration,
    ) -> (Option<String>, Duration, Vec<LlmAttempt>) {
        let cfg = AtypeConfig {
            llm_main_wait_secs: wait,
            ..config(backup)
        };
        let recorder = rec();
        let call = rewrite(order, settings, &cfg, TEXT, budget, day(26), &recorder);
        let (text, took) = timed(call).await;
        let attempts = recorder.take().map(|c| c.attempts).unwrap_or_default();
        (text, took, attempts)
    }

    /// A main model that answers after `delay`, and a quick fallback.
    async fn slow_main(delay: Duration) -> (Server, AppSettings, LlmFallback) {
        let server = Server::start(&[
            ("big", Slow(delay, "from big")),
            ("small", Text("from small")),
        ])
        .await;
        let settings = settings("cliproxy", &server.url, "big");
        (server, settings, fallback("cliproxy", "small"))
    }

    /// `took` is `expected` on the paused clock, give or take its steps.
    fn assert_about(took: Duration, expected: Duration) {
        assert!(
            took >= expected && took <= expected + Duration::from_millis(600),
            "{took:?}, expected about {expected:?}"
        );
    }

    fn is_reversed(order: &Order, settings: &AppSettings, backup: &LlmFallback) -> bool {
        order
            .in_use(settings, &config(Some(backup)), day(26))
            .is_some()
    }

    /// The automatic wait and chosen ones, below and above 4 s.
    const WAITS: [Option<u32>; 5] = [None, Some(2), Some(3), Some(4), Some(8)];

    /// [`waited`] with the choice for a main model that is too slow.
    async fn chosen(
        order: &Order,
        settings: &AppSettings,
        backup: &LlmFallback,
        stays: bool,
        wait: Option<u32>,
        budget: Duration,
    ) -> (Option<String>, Duration, Vec<LlmAttempt>) {
        let cfg = AtypeConfig {
            llm_main_wait_secs: wait,
            llm_timeout_stays_on_fallback: stays,
            ..config(Some(backup))
        };
        let recorder = rec();
        let call = rewrite(order, settings, &cfg, TEXT, budget, day(26), &recorder);
        let (text, took) = timed(call).await;
        let attempts = recorder.take().map(|c| c.attempts).unwrap_or_default();
        (text, took, attempts)
    }

    #[tokio::test(start_paused = true)]
    async fn the_automatic_wait_is_unchanged() {
        let [main_hotkey, command] = HOTKEYS;
        // Delay, budget, when the fallback takes over.
        for (delay, budget, given_up) in [
            (secs(1), main_hotkey, None),
            (secs(3), main_hotkey, Some(Duration::from_millis(1500))),
            (secs(3), command, None),
            (secs(6), command, Some(secs(4))),
        ] {
            let (_server, settings, backup) = slow_main(delay).await;
            let order = Order::new();
            let (text, took, attempts) =
                waited(&order, &settings, Some(&backup), None, budget).await;
            let expected = if given_up.is_some() {
                "from small"
            } else {
                "from big"
            };
            assert_eq!(text.as_deref(), Some(expected), "{delay:?} {budget:?}");
            assert_about(took, given_up.unwrap_or(delay));
            assert_eq!(
                attempts[0].limit_ms,
                main_limit(budget, None).as_millis() as u32
            );
            assert!(!is_reversed(&order, &settings, &backup));
        }
    }

    /// 8 s chosen, an answer at 6 s: past the automatic 4 s and, on the main
    /// hotkey, past the whole time budget.
    #[tokio::test(start_paused = true)]
    async fn a_chosen_wait_takes_a_slow_answer_on_both_hotkeys() {
        for budget in HOTKEYS {
            let (server, settings, backup) = slow_main(secs(6)).await;
            let order = Order::new();
            let (text, took, attempts) =
                waited(&order, &settings, Some(&backup), Some(8), budget).await;
            assert_eq!(text.as_deref(), Some("from big"), "{budget:?}");
            assert_about(took, secs(6));
            assert_eq!(attempts[0].limit_ms, 8000);
            assert_eq!(server.models(), ["big"]);
            assert!(!is_reversed(&order, &settings, &backup));
        }
    }

    /// The default, below and above 4 s: the fallback answers this dictation
    /// and the next one asks the main model first.
    #[tokio::test(start_paused = true)]
    async fn a_slow_answer_uses_the_fallback_for_that_dictation_only() {
        for budget in HOTKEYS {
            for wait in WAITS {
                let (server, settings, backup) = slow_main(secs(20)).await;
                let order = Order::new();
                let (text, took, attempts) =
                    chosen(&order, &settings, &backup, false, wait, budget).await;
                assert_eq!(text.as_deref(), Some("from small"), "{wait:?} {budget:?}");
                let limit = main_limit(budget, wait);
                assert_about(took, limit);
                assert_eq!(attempts[0].error, Some(ErrorKind::Timeout));
                assert_eq!(attempts[0].limit_ms, limit.as_millis() as u32);
                assert_eq!(attempts[1].limit_ms, budget.as_millis() as u32);
                assert_eq!(order.take_notice(), None);
                assert!(!is_reversed(&order, &settings, &backup));

                server.set(BOTH_UP);
                let (text, ..) = chosen(&order, &settings, &backup, false, wait, budget).await;
                assert_eq!(text.as_deref(), Some("from big"), "{wait:?} {budget:?}");
                assert_eq!(server.models(), ["big", "small", "big"]);
            }
        }
    }

    /// The other choice, below and above 4 s: the fallback is asked first
    /// until 改回主要模型.
    #[tokio::test(start_paused = true)]
    async fn a_slow_answer_can_keep_the_fallback_first() {
        for budget in HOTKEYS {
            for wait in WAITS {
                let (server, settings, backup) = slow_main(secs(20)).await;
                let order = Order::new();
                let (text, took, _) = chosen(&order, &settings, &backup, true, wait, budget).await;
                assert_eq!(text.as_deref(), Some("from small"), "{wait:?} {budget:?}");
                assert_about(took, main_limit(budget, wait));
                assert_eq!(order.take_notice().as_deref(), Some("small"));
                assert!(is_reversed(&order, &settings, &backup));

                server.set(BOTH_UP);
                let (text, ..) = chosen(&order, &settings, &backup, true, wait, budget).await;
                assert_eq!(text.as_deref(), Some("from small"), "{wait:?} {budget:?}");
                assert_eq!(server.models(), ["big", "small", "small"]);

                order.use_main();
                let (text, ..) = chosen(&order, &settings, &backup, true, wait, budget).await;
                assert_eq!(text.as_deref(), Some("from big"), "{wait:?} {budget:?}");
                assert_eq!(server.models(), ["big", "small", "small", "big"]);
                assert!(!is_reversed(&order, &settings, &backup));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_main_model_that_is_down_keeps_the_fallback_first_under_both_choices() {
        let server = Server::start(&[("big", Status(502)), ("small", Text("from small"))]).await;
        let closed = closed_url().await;
        for stays in [false, true] {
            for url in [&server.url, &closed] {
                let mut settings = settings("cliproxy", url, "big");
                set_url(&mut settings, "custom", &server.url);
                let backup = fallback("custom", "small");
                let order = Order::new();
                let (text, ..) = chosen(&order, &settings, &backup, stays, None, HOTKEYS[0]).await;
                assert_eq!(text.as_deref(), Some("from small"), "{stays} {url}");
                assert_eq!(order.take_notice().as_deref(), Some("small"));
                assert!(is_reversed(&order, &settings, &backup), "{stays} {url}");
            }
        }
    }

    #[test]
    fn a_missing_or_wrong_choice_is_the_default_and_keeps_the_other_settings() {
        for (written, read) in [
            ("true", true),
            ("false", false),
            ("null", false),
            ("1", false),
            (r#""true""#, false),
            ("[true]", false),
        ] {
            let json =
                format!(r#"{{"live_preview": false, "llm_timeout_stays_on_fallback": {written}}}"#);
            let cfg: AtypeConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(cfg.llm_timeout_stays_on_fallback, read, "{written}");
            assert!(!cfg.live_preview, "{written}");
        }
        let old: AtypeConfig = serde_json::from_str(r#"{"llm_main_wait_secs": 8}"#).unwrap();
        assert!(!old.llm_timeout_stays_on_fallback);
        assert_eq!(old.llm_main_wait_secs, Some(8));
    }

    #[tokio::test(start_paused = true)]
    async fn the_fallback_keeps_its_whole_budget_after_a_chosen_wait() {
        let [budget, _] = HOTKEYS;
        let server = Server::start(&[("big", Hang), ("small", Slow(secs(2), "from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let (text, took, _) =
            waited(&Order::new(), &settings, Some(&backup), Some(8), budget).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_about(took, secs(10));
    }

    /// Refused, and a connection that never completes: neither costs the wait.
    #[tokio::test(start_paused = true)]
    async fn an_unreachable_main_model_fails_fast_however_long_the_wait() {
        let server = Server::start(&[("small", Text("from small"))]).await;
        let silent = Server::start(&[]).await;
        for url in [
            closed_url().await,
            silent.url.replace("http://", "https://"),
        ] {
            let mut settings = settings("cliproxy", &url, "big");
            set_url(&mut settings, "custom", &server.url);
            let backup = fallback("custom", "small");
            let order = Order::new();
            let (text, took, attempts) =
                waited(&order, &settings, Some(&backup), Some(30), HOTKEYS[1]).await;
            assert_eq!(text.as_deref(), Some("from small"), "{url}");
            assert!(took <= Duration::from_millis(1600), "{url} {took:?}");
            assert_eq!(attempts[0].error, Some(ErrorKind::Connect), "{url}");
            assert!(is_reversed(&order, &settings, &backup));
        }
    }

    /// The fallback is asked first and fails: the main model gets the same
    /// chosen wait.
    #[tokio::test(start_paused = true)]
    async fn a_chosen_wait_also_holds_while_reversed() {
        for budget in HOTKEYS {
            let (server, settings, backup) = slow_main(secs(20)).await;
            let order = Order::new();
            chosen(&order, &settings, &backup, true, Some(8), budget).await;
            server.set(&[("big", Slow(secs(6), "from big")), ("small", Status(502))]);
            let (text, took, attempts) =
                waited(&order, &settings, Some(&backup), Some(8), budget).await;
            assert_eq!(text.as_deref(), Some("from big"), "{budget:?}");
            assert_about(took, secs(6));
            assert_eq!((attempts[1].role, attempts[1].limit_ms), (Role::Main, 8000));
            assert!(!is_reversed(&order, &settings, &backup));
        }
    }

    /// No fallback, or one without a model: the time budget alone counts.
    #[tokio::test(start_paused = true)]
    async fn without_a_fallback_the_chosen_wait_has_no_effect() {
        let [budget, _] = HOTKEYS;
        let unfinished = fallback("cliproxy", "");
        for backup in [None, Some(&unfinished)] {
            // A longer wait does not stretch the budget, a shorter one does
            // not cut it.
            for (wait, delay, expected) in [
                (30, secs(4), None),
                (2, Duration::from_millis(2200), Some("from big")),
            ] {
                let (_server, settings, _) = slow_main(delay).await;
                let (text, took, attempts) =
                    waited(&Order::new(), &settings, backup, Some(wait), budget).await;
                assert_eq!(text.as_deref(), expected);
                assert_about(took, delay.min(budget));
                assert_eq!(attempts[0].limit_ms, budget.as_millis() as u32);
            }
        }
    }

    #[test]
    fn a_wrong_wait_is_clamped_or_automatic_and_keeps_the_other_settings() {
        for (written, read) in [
            ("2", Some(2)),
            ("8", Some(8)),
            ("30", Some(30)),
            ("null", None),
            ("0", Some(2)),
            ("1", Some(2)),
            ("31", Some(30)),
            ("-8", Some(2)),
            ("8.5", Some(9)),
            ("4294967304", Some(30)),
            (r#""8""#, None),
            ("true", None),
            ("[8]", None),
            (r#"{"secs":8}"#, None),
        ] {
            let json = format!(r#"{{"live_preview": false, "llm_main_wait_secs": {written}}}"#);
            let cfg: AtypeConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(cfg.llm_main_wait_secs, read, "{written}");
            assert!(!cfg.live_preview, "{written}");
        }
        let old: AtypeConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(old.llm_main_wait_secs, None);
    }

    // What gets recorded for the History page.

    /// One dictation and what it recorded.
    async fn recorded(
        order: &Order,
        settings: &AppSettings,
        backup: Option<&LlmFallback>,
    ) -> (Option<String>, Vec<LlmAttempt>) {
        let recorder = rec();
        let cfg = config(backup);
        let text = rewrite(order, settings, &cfg, TEXT, BUDGET, day(26), &recorder).await;
        let attempts = recorder.take().map(|c| c.attempts).unwrap_or_default();
        (text, attempts)
    }

    /// Model, role, failure and status of each attempt.
    fn steps(attempts: &[LlmAttempt]) -> Vec<(&str, Role, Option<ErrorKind>, Option<u16>)> {
        attempts
            .iter()
            .map(|a| (a.model.as_str(), a.role, a.error, a.http_status))
            .collect()
    }

    const OK: Option<ErrorKind> = None;

    #[tokio::test]
    async fn each_way_the_main_model_fails_is_recorded() {
        let share = BUDGET * MAIN_SHARE_PERCENT / 100;
        for (reply, error, status) in [
            (Status(502), ErrorKind::Http, Some(502)),
            (Status(401), ErrorKind::Http, Some(401)),
            (Text("  "), ErrorKind::Unusable, None),
            (Hang, ErrorKind::Timeout, None),
        ] {
            let server = Server::start(&[("big", reply), ("small", Text("from small"))]).await;
            let settings = settings("cliproxy", &server.url, "big");
            let backup = fallback("cliproxy", "small");
            let (text, attempts) = recorded(&Order::new(), &settings, Some(&backup)).await;
            assert_eq!(text.as_deref(), Some("from small"));
            assert_eq!(
                steps(&attempts),
                [
                    ("big", Role::Main, Some(error), status),
                    ("small", Role::Fallback, OK, None)
                ]
            );
            assert_eq!(attempts[0].limit_ms, share.as_millis() as u32);
            assert_eq!(attempts[1].limit_ms, BUDGET.as_millis() as u32);
            assert_eq!([attempts[0].position, attempts[1].position], [1, 2]);
            assert_eq!(attempts[0].call_id, attempts[1].call_id);
            assert_eq!(attempts[0].chars, TEXT.chars().count() as u32);
            assert_eq!(attempts[0].provider_id, "cliproxy");
            if error == ErrorKind::Timeout {
                assert!(attempts[0].duration_ms >= share.as_millis() as u32);
            }
        }
    }

    #[tokio::test]
    async fn no_connection_is_told_apart_from_a_slow_answer() {
        let server = Server::start(&[("small", Text("from small"))]).await;
        let silent = Server::start(&[]).await;
        // Refused, and a TLS connection that never completes.
        for url in [
            closed_url().await,
            silent.url.replace("http://", "https://"),
        ] {
            let mut settings = settings("cliproxy", &url, "big");
            set_url(&mut settings, "custom", &server.url);
            let backup = fallback("custom", "small");
            let (_, attempts) = recorded(&Order::new(), &settings, Some(&backup)).await;
            assert_eq!(attempts[0].error, Some(ErrorKind::Connect), "{url}");
        }
    }

    #[tokio::test]
    async fn both_failing_and_the_reversed_order_are_recorded() {
        let server = Server::start(&[("big", Status(502)), ("small", Status(500))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let order = Order::new();
        let (text, attempts) = recorded(&order, &settings, Some(&backup)).await;
        assert_eq!(text, None);
        assert_eq!(
            steps(&attempts),
            [
                ("big", Role::Main, Some(ErrorKind::Http), Some(502)),
                ("small", Role::Fallback, Some(ErrorKind::Http), Some(500))
            ]
        );

        server.set(BIG_DOWN);
        recorded(&order, &settings, Some(&backup)).await;
        // Reversed now: the fallback alone.
        let (_, attempts) = recorded(&order, &settings, Some(&backup)).await;
        assert_eq!(steps(&attempts), [("small", Role::Fallback, OK, None)]);
        assert_eq!(attempts[0].position, 1);
        // Reversed and the fallback fails: the main model is tried second.
        server.set(&[("big", Text("from big")), ("small", Status(500))]);
        let (text, attempts) = recorded(&order, &settings, Some(&backup)).await;
        assert_eq!(text.as_deref(), Some("from big"));
        assert_eq!(
            steps(&attempts),
            [
                ("small", Role::Fallback, Some(ErrorKind::Http), Some(500)),
                ("big", Role::Main, OK, None)
            ]
        );
    }

    #[tokio::test]
    async fn without_a_fallback_one_attempt_is_recorded() {
        let server = Server::start(&[("big", Text("from big"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let (_, attempts) = recorded(&Order::new(), &settings, None).await;
        assert_eq!(steps(&attempts), [("big", Role::Main, OK, None)]);
        assert_eq!(attempts[0].limit_ms, BUDGET.as_millis() as u32);

        // A blank answer is kept as it is (nothing gets pasted) but unusable.
        server.set(&[("big", Text(" "))]);
        let (text, attempts) = recorded(&Order::new(), &settings, None).await;
        assert_eq!(text.as_deref().map(str::trim), Some(""));
        assert_eq!(attempts[0].error, Some(ErrorKind::Unusable));
    }

    #[tokio::test]
    async fn a_model_that_is_not_set_up_is_recorded_as_such() {
        let server = Server::start(&[("small", Text("from small"))]).await;
        // No model chosen; a public CLI Proxy address without a key.
        for (url, model) in [
            (server.url.as_str(), ""),
            ("https://proxy.example.com/v1", "big"),
        ] {
            let mut settings = settings("cliproxy", url, model);
            set_url(&mut settings, "custom", &server.url);
            let backup = fallback("custom", "small");
            let (_, attempts) = recorded(&Order::new(), &settings, Some(&backup)).await;
            assert_eq!(attempts[0].error, Some(ErrorKind::NotSetUp), "{url}");
            assert_eq!(attempts[1].error, OK);
            let (_, alone) = recorded(&Order::new(), &settings, None).await;
            assert_eq!(alone[0].error, Some(ErrorKind::NotSetUp), "{url}");
        }
    }

    #[tokio::test]
    async fn a_cancelled_call_is_still_recorded() {
        let server = Server::start(&[("big", Status(502)), ("small", Hang)]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cfg = config(Some(&fallback("cliproxy", "small")));
        let recorder = rec();
        let order = Order::new();
        let call = rewrite(&order, &settings, &cfg, TEXT, BUDGET, day(26), &recorder);
        // Given up while the fallback is being asked.
        assert!(tokio::time::timeout(BUDGET / 2, call).await.is_err());
        let attempts = recorder.take().unwrap().attempts;
        assert_eq!(
            steps(&attempts),
            [
                ("big", Role::Main, Some(ErrorKind::Http), Some(502)),
                ("small", Role::Fallback, Some(ErrorKind::Cancelled), None)
            ]
        );
        assert!(recorder.take().is_none(), "saved once");
    }

    #[tokio::test]
    async fn nothing_to_send_records_nothing() {
        let settings = settings("cliproxy", &closed_url().await, "big");
        for backup in [None, Some(fallback("cliproxy", "small"))] {
            let recorder = rec();
            let cfg = config(backup.as_ref());
            rewrite(
                &Order::new(),
                &settings,
                &cfg,
                " ",
                BUDGET,
                day(26),
                &recorder,
            )
            .await;
            assert_eq!(recorder.call_id(), None);
            assert!(recorder.take().is_none());
        }
    }

    #[test]
    fn an_error_status_outlives_the_time_limit() {
        let elapsed = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(async {
                    tokio::time::timeout(Duration::ZERO, std::future::pending::<Option<String>>())
                        .await
                })
        };
        let error_answer = Some((ErrorKind::Http, Some(503)));
        assert_eq!(failure_of(&elapsed(), error_answer), error_answer);
        assert_eq!(
            failure_of(&elapsed(), Some((ErrorKind::Connect, None))),
            Some((ErrorKind::Timeout, None))
        );
        assert_eq!(failure_of(&Ok(Some("hi".into())), error_answer), None);
        assert_eq!(
            failure_of(&Ok(Some(" ".into())), error_answer),
            Some((ErrorKind::Unusable, None))
        );
        assert_eq!(
            failure_of(&Ok(None), None),
            Some((ErrorKind::Unusable, None))
        );
    }

    // The user's own request parameters.

    /// `backup`, with these texts saved for the main model and the fallback.
    fn with_fields(
        backup: Option<&LlmFallback>,
        main: &[(&str, &str)],
        fallback: &[(&str, &str)],
    ) -> AtypeConfig {
        let mut cfg = config(backup);
        for (provider, text) in main {
            cfg.llm_request_fields.save(provider, text);
        }
        for (provider, text) in fallback {
            cfg.llm_fallback_request_fields.save(provider, text);
        }
        cfg
    }

    /// One dictation with `cfg` in a freshly started order.
    async fn with_cfg(
        settings: &AppSettings,
        cfg: &AtypeConfig,
    ) -> (Option<String>, Vec<LlmAttempt>) {
        let recorder = rec();
        let text = rewrite(
            &Order::new(),
            settings,
            cfg,
            TEXT,
            BUDGET,
            day(26),
            &recorder,
        )
        .await;
        let attempts = recorder.take().map(|c| c.attempts).unwrap_or_default();
        (text, attempts)
    }

    /// Model and everything but `model`, `messages` and `stream` of each request.
    fn extras(server: &Server) -> Vec<(String, serde_json::Value)> {
        server
            .seen()
            .into_iter()
            .map(|r| {
                let mut body = r.body.as_object().unwrap().clone();
                let model = body.remove("model").unwrap();
                assert_eq!(body.remove("stream"), Some(false.into()));
                assert!(body.remove("messages").unwrap().is_array());
                (model.as_str().unwrap().to_string(), body.into())
            })
            .collect()
    }

    fn big(value: serde_json::Value) -> (String, serde_json::Value) {
        ("big".to_string(), value)
    }

    #[tokio::test]
    async fn main_and_fallback_each_send_their_own_fields() {
        let server = Server::start(BIG_DOWN).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let cfg = with_fields(
            Some(&backup),
            &[("cliproxy", r#"{"temperature": 0}"#)],
            &[("cliproxy", r#"{"top_p": 1}"#)],
        );
        let (text, _) = with_cfg(&settings, &cfg).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(
            extras(&server),
            [
                big(serde_json::json!({ "reasoning_effort": "none", "temperature": 0 })),
                (
                    "small".to_string(),
                    serde_json::json!({ "reasoning_effort": "none", "top_p": 1 })
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_field_wins_over_atypes_no_thinking_field() {
        for (written, sent) in [
            (
                r#"{"reasoning_effort": "low"}"#,
                serde_json::json!({ "reasoning_effort": "low" }),
            ),
            // Another way of saying the same: Atype's own is left out.
            (
                r#"{"thinking": {"type": "disabled"}}"#,
                serde_json::json!({ "thinking": { "type": "disabled" } }),
            ),
            (
                r#"{"chat_template_kwargs": {"enable_thinking": false}}"#,
                serde_json::json!({ "chat_template_kwargs": { "enable_thinking": false } }),
            ),
        ] {
            let server = Server::start(&[("big", Text("from big"))]).await;
            let settings = settings("cliproxy", &server.url, "big");
            let cfg = with_fields(None, &[("cliproxy", written)], &[]);
            with_cfg(&settings, &cfg).await;
            assert_eq!(extras(&server), [big(sent)], "{written}");
        }
    }

    #[tokio::test]
    async fn without_usable_fields_the_request_is_todays() {
        let hand_edited: AtypeConfig = serde_json::from_value(serde_json::json!({
            "llm_request_fields": {
                "cliproxy": { "text": "x", "used": "{\"model\": \"other\", \"stream\": true}" },
            },
        }))
        .unwrap();
        let mut configs = vec![hand_edited, config(None)];
        for text in ["", "{}", "{", r#"{"messages": []}"#] {
            configs.push(with_fields(None, &[("cliproxy", text)], &[]));
        }
        // Saved for another provider.
        configs.push(with_fields(None, &[("gemini", r#"{"a": 1}"#)], &[]));
        for cfg in configs {
            let server = Server::start(&[("big", Text("from big"))]).await;
            let settings = settings("cliproxy", &server.url, "big");
            let (text, _) = with_cfg(&settings, &cfg).await;
            assert_eq!(text.as_deref(), Some("from big"));
            assert_eq!(
                extras(&server),
                [big(serde_json::json!({ "reasoning_effort": "none" }))]
            );
        }
    }

    #[tokio::test]
    async fn a_refused_field_is_left_out_and_history_says_so() {
        let server = Server::start(&[("big", Refusing(&["foo"], Duration::ZERO))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cfg = with_fields(None, &[("cliproxy", r#"{"foo": 1}"#)], &[]);
        for _ in 0..2 {
            let (text, attempts) = with_cfg(&settings, &cfg).await;
            assert_eq!(text.as_deref(), Some("accepted"));
            let [attempt] = &attempts[..] else {
                panic!("{attempts:?}")
            };
            assert_eq!(attempt.error, None);
            assert_eq!(attempt.fields_refused, Some(400));
            assert_eq!(
                attempt.reason.as_deref(),
                Some("invalid_request_error · \"foo\"")
            );
        }
        let none = serde_json::json!({ "reasoning_effort": "none" });
        assert_eq!(
            extras(&server),
            [
                big(serde_json::json!({ "reasoning_effort": "none", "foo": 1 })),
                big(serde_json::json!({ "foo": 1 })),
                big(none.clone()),
                // The next dictation goes straight to what works.
                big(none),
            ]
        );
    }

    #[tokio::test]
    async fn a_refused_no_thinking_field_keeps_the_users_fields() {
        let server =
            Server::start(&[("big", Refusing(&["reasoning_effort"], Duration::ZERO))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cfg = with_fields(None, &[("cliproxy", r#"{"foo": 1}"#)], &[]);
        for _ in 0..2 {
            let (text, attempts) = with_cfg(&settings, &cfg).await;
            assert_eq!(text.as_deref(), Some("accepted"));
            assert_eq!(attempts[0].fields_refused, None);
            assert_eq!(attempts[0].reason, None);
        }
        let own = serde_json::json!({ "foo": 1 });
        assert_eq!(
            extras(&server),
            [
                big(serde_json::json!({ "reasoning_effort": "none", "foo": 1 })),
                big(own.clone()),
                big(own),
            ]
        );
    }

    /// The user's own thinking field replaces Atype's, until it is refused:
    /// then the request is the one without fields, not a bare one.
    #[tokio::test]
    async fn a_refused_thinking_field_of_the_users_brings_atypes_back() {
        let server = Server::start(&[("big", Refusing(&["reasoning"], Duration::ZERO))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cfg = with_fields(None, &[("cliproxy", r#"{"reasoning": 1}"#)], &[]);
        for _ in 0..2 {
            let (text, attempts) = with_cfg(&settings, &cfg).await;
            assert_eq!(text.as_deref(), Some("accepted"));
            assert_eq!(attempts[0].fields_refused, Some(400));
        }
        let none = serde_json::json!({ "reasoning_effort": "none" });
        assert_eq!(
            extras(&server),
            [
                big(serde_json::json!({ "reasoning": 1 })),
                big(none.clone()),
                big(none),
            ]
        );
    }

    /// Too many requests says nothing about which field was wrong.
    #[tokio::test]
    async fn a_later_busy_server_does_not_hide_a_refusal() {
        let server = Server::start(&[("big", RefusingThen(&["foo"], 429))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cfg = with_fields(None, &[("cliproxy", r#"{"foo": 1}"#)], &[]);
        let (text, attempts) = with_cfg(&settings, &cfg).await;
        assert_eq!(text, None);
        assert_eq!(attempts[0].http_status, Some(429));
        assert_eq!(attempts[0].fields_refused, Some(400));

        server.set(&[("big", Refusing(&["foo"], Duration::ZERO))]);
        server.seen.lock().unwrap().clear();
        let (text, attempts) = with_cfg(&settings, &cfg).await;
        assert_eq!(text.as_deref(), Some("accepted"));
        assert_eq!(attempts[0].fields_refused, Some(400));
        assert_eq!(
            extras(&server),
            [big(serde_json::json!({ "reasoning_effort": "none" }))]
        );
    }

    #[tokio::test]
    async fn changed_fields_are_tried_again() {
        let server = Server::start(&[("big", Refusing(&["foo"], Duration::ZERO))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        with_cfg(
            &settings,
            &with_fields(None, &[("cliproxy", r#"{"foo": 1}"#)], &[]),
        )
        .await;
        server.seen.lock().unwrap().clear();
        let cfg = with_fields(None, &[("cliproxy", r#"{"bar": 1}"#)], &[]);
        let (_, attempts) = with_cfg(&settings, &cfg).await;
        assert_eq!(attempts[0].fields_refused, None);
        assert_eq!(
            extras(&server),
            [big(
                serde_json::json!({ "reasoning_effort": "none", "bar": 1 })
            )]
        );
    }

    /// A bad key can answer 400 as well: the fields are not the problem.
    #[tokio::test]
    async fn when_nothing_is_accepted_the_fields_are_not_blamed() {
        let server = Server::start(&[("big", Status(400))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cfg = with_fields(None, &[("cliproxy", r#"{"foo": 1}"#)], &[]);
        for dictation in 1..=2 {
            let (text, attempts) = with_cfg(&settings, &cfg).await;
            assert_eq!(text, None);
            assert_eq!(attempts[0].error, Some(ErrorKind::Http));
            assert_eq!(attempts[0].http_status, Some(400));
            assert_eq!(attempts[0].reason.as_deref(), Some("upstream_error"));
            assert_eq!(attempts[0].fields_refused, None);
            assert_eq!(server.seen().len(), 4 * dictation);
        }
    }

    /// The time budget cuts the chain off: the next dictation carries on from
    /// there instead of repeating it.
    #[tokio::test]
    async fn a_refusal_outlives_a_timeout() {
        let server = Server::start(&[("big", Refusing(&["foo"], BUDGET * 3))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cfg = with_fields(None, &[("cliproxy", r#"{"foo": 1}"#)], &[]);
        let (text, attempts) = with_cfg(&settings, &cfg).await;
        assert_eq!(text, None);
        assert_eq!(attempts[0].error, Some(ErrorKind::Timeout));
        assert_eq!(attempts[0].http_status, None);
        assert_eq!(attempts[0].fields_refused, Some(400));

        server.set(&[("big", Refusing(&["foo"], Duration::ZERO))]);
        server.seen.lock().unwrap().clear();
        let (text, attempts) = with_cfg(&settings, &cfg).await;
        assert_eq!(text.as_deref(), Some("accepted"));
        assert_eq!(attempts[0].fields_refused, Some(400));
        assert_eq!(
            extras(&server),
            [big(serde_json::json!({ "reasoning_effort": "none" }))]
        );
    }

    #[tokio::test]
    async fn a_cut_off_answer_is_not_pasted_when_fields_were_sent() {
        let server = Server::start(&[("big", Cut("half a")), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let backup = fallback("cliproxy", "small");
        let cfg = with_fields(Some(&backup), &[("cliproxy", r#"{"max_tokens": 1}"#)], &[]);
        let order = Order::new();
        let recorder = rec();
        let text = rewrite(&order, &settings, &cfg, TEXT, BUDGET, day(26), &recorder).await;
        assert_eq!(text.as_deref(), Some("from small"));
        let attempts = recorder.take().unwrap().attempts;
        assert_eq!(attempts[0].error, Some(ErrorKind::Unusable));
        assert_eq!(attempts[0].reason.as_deref(), Some("length"));
        // The model is not down.
        assert!(!is_reversed(&order, &settings, &backup));

        // Without fields the answer is taken as before.
        let (text, _) = with_cfg(&settings, &config(None)).await;
        assert_eq!(text.as_deref(), Some("half a"));
    }

    #[tokio::test]
    async fn an_error_status_keeps_its_reason_without_fields_too() {
        let server = Server::start(&[("big", Status(502))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let (_, attempts) = with_cfg(&settings, &config(None)).await;
        assert_eq!(attempts[0].reason.as_deref(), Some("upstream_error"));
        assert_eq!(attempts[0].fields_refused, None);
    }
}
