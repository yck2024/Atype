//! A second provider and model for the LLM step, for when the selected one
//! fails: for example a main endpoint that is reachable only on some networks.
//!
//! Both attempts share the call's existing time budget, so a fallback never
//! makes a dictation wait longer than before. After the main model fails, the
//! next calls go straight to the fallback for [`COOLDOWN`], so an unstable
//! network does not cost the wait every time. Without a fallback, the call is
//! the same single attempt as ever. See `docs/adr/0003-llm-fallback.md`.

use super::config::AtypeConfig;
use crate::settings::{AppSettings, APPLE_INTELLIGENCE_PROVIDER_ID};
use log::{info, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Share of the time budget the main model may use when a fallback is set.
/// The fallback gets whatever is left.
const MAIN_SHARE_PERCENT: u32 = 60;
/// Longest wait for the main endpoint to accept a connection (never more than
/// half of the main model's share).
const MAX_CONNECT: Duration = Duration::from_secs(1);
/// How long to skip the main model after it failed.
const COOLDOWN: Duration = Duration::from_secs(60);

static MAIN_COOLDOWN: Cooldown = Cooldown::new(COOLDOWN);

/// The fallback in `atype.json`. The address and key are the ones stored for
/// that provider; it may be the main provider with another model.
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

#[derive(Default)]
struct CooldownState {
    until: Option<Instant>,
    /// Counts settings changes, so a call that started before one cannot
    /// start a cool-down after it.
    generation: u64,
}

struct Cooldown {
    length: Duration,
    state: Mutex<CooldownState>,
}

impl Cooldown {
    const fn new(length: Duration) -> Self {
        Self {
            length,
            state: Mutex::new(CooldownState {
                until: None,
                generation: 0,
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, CooldownState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the main model is being skipped, and the current generation.
    fn check(&self) -> (bool, u64) {
        let state = self.state();
        let active = state.until.is_some_and(|until| Instant::now() < until);
        (active, state.generation)
    }

    /// The main model failed: skip it for a while.
    fn start(&self, generation: u64) {
        let mut state = self.state();
        if state.generation == generation {
            state.until = Some(Instant::now() + self.length);
        }
    }

    /// The fallback failed too: skipping the main model gains nothing.
    fn stop(&self) {
        self.state().until = None;
    }

    fn settings_changed(&self) {
        let mut state = self.state();
        state.until = None;
        state.generation += 1;
    }
}

/// A provider, address, key, model, fallback or time budget was saved: try the
/// main model again at once.
pub fn settings_changed() {
    MAIN_COOLDOWN.settings_changed();
}

/// Rewrite `text` with the selected model and, when that fails, with the
/// fallback. Never takes longer than `budget`; `None` means "paste the local
/// text".
pub async fn rewrite(
    settings: &AppSettings,
    cfg: &AtypeConfig,
    text: &str,
    budget: Duration,
) -> Option<String> {
    rewrite_with(
        &MAIN_COOLDOWN,
        settings,
        cfg.llm_fallback.as_ref(),
        text,
        budget,
    )
    .await
}

async fn rewrite_with(
    cooldown: &Cooldown,
    settings: &AppSettings,
    fallback: Option<&LlmFallback>,
    text: &str,
    budget: Duration,
) -> Option<String> {
    let Some(fallback) = fallback.and_then(|f| f.select(settings)) else {
        return attempt(settings, text, budget, None).await;
    };
    // Without text or a prompt no model gets called, so nothing failed.
    if text.trim().is_empty() || !has_prompt(settings) {
        return None;
    }

    let started = Instant::now();
    let (skip_main, generation) = cooldown.check();
    if !skip_main {
        let share = budget * MAIN_SHARE_PERCENT / 100;
        let connect = MAX_CONNECT.min(share / 2);
        if let Some(answer) = answer(settings, text, share, Some(connect)).await {
            info!(
                "Atype: the main model answered in {:?} ({})",
                started.elapsed(),
                describe(settings)
            );
            return Some(answer);
        }
        cooldown.start(generation);
    }

    let why = if skip_main {
        "main model skipped, it failed a moment ago"
    } else {
        "main model failed"
    };
    let left = budget.saturating_sub(started.elapsed());
    let answer = answer(&fallback, text, left, None).await;
    if answer.is_some() {
        info!(
            "Atype: the fallback model answered in {:?} ({}); {why}",
            started.elapsed(),
            describe(&fallback)
        );
    } else {
        cooldown.stop();
        warn!(
            "Atype: the fallback model failed as well ({}); {why}; pasting the local text",
            describe(&fallback)
        );
    }
    answer
}

/// One attempt that must finish within `limit`.
async fn attempt(
    settings: &AppSettings,
    text: &str,
    limit: Duration,
    connect_timeout: Option<Duration>,
) -> Option<String> {
    let call = crate::actions::post_process_transcription(settings, text, connect_timeout);
    match tokio::time::timeout(limit, call).await {
        Ok(result) => result,
        Err(_) => {
            warn!("Atype: LLM post-processing exceeded {limit:?}");
            None
        }
    }
}

/// [`attempt`], with an empty answer counted as a failure.
async fn answer(
    settings: &AppSettings,
    text: &str,
    limit: Duration,
    connect_timeout: Option<Duration>,
) -> Option<String> {
    attempt(settings, text, limit, connect_timeout)
        .await
        .filter(|answer| !answer.trim().is_empty())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    const BUDGET: Duration = Duration::from_millis(1500);
    const TEXT: &str = "明天下午三點開會";

    /// What the mock server does with a request.
    #[derive(Clone, Copy)]
    enum Reply {
        Text(&'static str),
        Status(u16),
        Hang,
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
            let length: usize = header(&head, "content-length").unwrap().parse().unwrap();
            if data.len() >= end + 4 + length {
                break (head, data[end + 4..end + 4 + length].to_vec());
            }
        };
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let reply = replies
            .lock()
            .unwrap()
            .iter()
            .find(|(model, _)| body["model"] == *model)
            .map_or(Status(404), |(_, reply)| *reply);
        seen.lock().unwrap().push(Seen {
            path: head.split(' ').nth(1).unwrap().to_string(),
            authorization: header(&head, "authorization"),
            body,
        });
        let (status, body) = match reply {
            Hang => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return;
            }
            Status(code) => (code, r#"{"error":{"type":"upstream_error"}}"#.to_string()),
            Text(text) => (
                200,
                serde_json::json!({ "choices": [{ "message": { "content": text } }] }).to_string(),
            ),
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

    async fn run(
        cooldown: &Cooldown,
        settings: &AppSettings,
        backup: Option<&LlmFallback>,
    ) -> Option<String> {
        rewrite_with(cooldown, settings, backup, TEXT, BUDGET).await
    }

    #[tokio::test]
    async fn main_answers_and_the_fallback_is_not_called() {
        let server = Server::start(&[("big", Text("from big")), ("small", Text("no"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cooldown = Cooldown::new(COOLDOWN);
        let backup = fallback("cliproxy", "small");
        for _ in 0..2 {
            let text = run(&cooldown, &settings, Some(&backup)).await;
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
            let text = run(
                &Cooldown::new(COOLDOWN),
                &settings,
                Some(&fallback("cliproxy", "small")),
            )
            .await;
            assert_eq!(text.as_deref(), Some("from small"), "status {status}");
            assert_eq!(server.models(), ["big", "small"]);
            assert!(started.elapsed() < BUDGET);
        }
    }

    #[tokio::test]
    async fn a_refused_connection_uses_the_fallback() {
        let server = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", &closed_url().await, "big");
        set_url(&mut settings, "custom", &server.url);
        let started = Instant::now();
        let text = run(
            &Cooldown::new(COOLDOWN),
            &settings,
            Some(&fallback("custom", "small")),
        )
        .await;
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
        let text = run(
            &Cooldown::new(COOLDOWN),
            &settings,
            Some(&fallback("cliproxy", "small")),
        )
        .await;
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
        let text = run(
            &Cooldown::new(COOLDOWN),
            &settings,
            Some(&fallback("custom", "small")),
        )
        .await;
        let took = started.elapsed();
        assert_eq!(text.as_deref(), Some("from small"));
        assert!(took < BUDGET * MAIN_SHARE_PERCENT / 100, "{took:?}");
    }

    #[tokio::test]
    async fn a_hanging_main_leaves_the_fallback_its_share() {
        let server = Server::start(&[("big", Hang), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let started = Instant::now();
        let text = run(
            &Cooldown::new(COOLDOWN),
            &settings,
            Some(&fallback("cliproxy", "small")),
        )
        .await;
        let took = started.elapsed();
        assert_eq!(text.as_deref(), Some("from small"));
        assert!(took >= BUDGET * MAIN_SHARE_PERCENT / 100, "{took:?}");
        assert!(took < BUDGET, "{took:?}");
    }

    #[tokio::test]
    async fn both_hanging_ends_with_the_local_text_within_the_budget() {
        let server = Server::start(&[("big", Hang), ("small", Hang)]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let started = Instant::now();
        let text = run(
            &Cooldown::new(COOLDOWN),
            &settings,
            Some(&fallback("cliproxy", "small")),
        )
        .await;
        let took = started.elapsed();
        assert_eq!(text, None);
        assert!(took < BUDGET + Duration::from_millis(300), "{took:?}");
        assert_eq!(server.models(), ["big", "small"]);
    }

    #[tokio::test]
    async fn both_failing_ends_with_the_local_text_and_tries_main_next_time() {
        let server = Server::start(&[("big", Status(502)), ("small", Status(500))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cooldown = Cooldown::new(COOLDOWN);
        let backup = fallback("cliproxy", "small");
        assert_eq!(run(&cooldown, &settings, Some(&backup)).await, None);
        assert_eq!(run(&cooldown, &settings, Some(&backup)).await, None);
        assert_eq!(server.models(), ["big", "small", "big", "small"]);
    }

    #[tokio::test]
    async fn an_empty_answer_counts_as_a_failure() {
        let server = Server::start(&[("big", Text(" ")), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let text = run(
            &Cooldown::new(COOLDOWN),
            &settings,
            Some(&fallback("cliproxy", "small")),
        )
        .await;
        assert_eq!(text.as_deref(), Some("from small"));
    }

    #[tokio::test]
    async fn the_main_model_is_skipped_until_the_cooldown_ends() {
        let server = Server::start(&[("big", Status(502)), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cooldown = Cooldown::new(Duration::from_millis(1000));
        let backup = fallback("cliproxy", "small");

        run(&cooldown, &settings, Some(&backup)).await;
        server.set(&[("big", Text("from big")), ("small", Text("from small"))]);
        let text = run(&cooldown, &settings, Some(&backup)).await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(server.models(), ["big", "small", "small"]);

        tokio::time::sleep(Duration::from_millis(1050)).await;
        let text = run(&cooldown, &settings, Some(&backup)).await;
        assert_eq!(text.as_deref(), Some("from big"));
    }

    #[tokio::test]
    async fn a_settings_change_ends_the_cooldown() {
        let server = Server::start(&[("big", Status(502)), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cooldown = Cooldown::new(COOLDOWN);
        let backup = fallback("cliproxy", "small");
        run(&cooldown, &settings, Some(&backup)).await;
        cooldown.settings_changed();
        run(&cooldown, &settings, Some(&backup)).await;
        assert_eq!(server.models(), ["big", "small", "big", "small"]);
    }

    #[test]
    fn a_call_from_before_a_settings_change_starts_no_cooldown() {
        let cooldown = Cooldown::new(COOLDOWN);
        let (_, generation) = cooldown.check();
        cooldown.settings_changed();
        cooldown.start(generation);
        assert!(!cooldown.check().0);
    }

    #[tokio::test]
    async fn a_cancelled_dictation_calls_no_fallback_and_starts_no_cooldown() {
        let server = Server::start(&[("big", Hang), ("small", Text("from small"))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cooldown = Cooldown::new(COOLDOWN);
        let backup = fallback("cliproxy", "small");
        // Cancelling drops the call (`complete_unless_cancelled`).
        let cancelled = tokio::time::timeout(
            Duration::from_millis(300),
            run(&cooldown, &settings, Some(&backup)),
        )
        .await;
        assert!(cancelled.is_err());
        assert_eq!(server.models(), ["big"]);
        assert!(!cooldown.check().0);
    }

    #[tokio::test]
    async fn nothing_to_rewrite_calls_nothing_and_starts_no_cooldown() {
        let server = Server::start(&[]).await;
        let mut settings = settings("cliproxy", &server.url, "big");
        let cooldown = Cooldown::new(COOLDOWN);
        let backup = fallback("cliproxy", "small");
        let text = rewrite_with(&cooldown, &settings, Some(&backup), " ", BUDGET).await;
        assert_eq!(text, None);
        settings.post_process_selected_prompt_id = None;
        assert_eq!(run(&cooldown, &settings, Some(&backup)).await, None);
        assert!(server.models().is_empty());
        assert!(!cooldown.check().0);
    }

    #[tokio::test]
    async fn without_a_fallback_there_is_one_attempt_with_the_whole_budget() {
        let server = Server::start(&[("big", Status(502))]).await;
        let settings = settings("cliproxy", &server.url, "big");
        let cooldown = Cooldown::new(COOLDOWN);
        assert_eq!(run(&cooldown, &settings, None).await, None);
        // A fallback without a model is not set up yet, so it is off too.
        let unfinished = fallback("cliproxy", "");
        assert_eq!(run(&cooldown, &settings, Some(&unfinished)).await, None);
        // No cool-down either: the next call asks the same model again.
        server.set(&[("big", Text("from big"))]);
        let text = run(&cooldown, &settings, None).await;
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
        });
        assert!(server.seen().iter().all(|r| r.body == expected));

        server.set(&[("big", Hang)]);
        let started = Instant::now();
        assert_eq!(run(&cooldown, &settings, None).await, None);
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
                let text = run(
                    &Cooldown::new(COOLDOWN),
                    &settings,
                    Some(&fallback(provider, "small")),
                )
                .await;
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
    async fn each_provider_gets_its_own_key() {
        let main = Server::start(&[("big", Status(502))]).await;
        let other = Server::start(&[("small", Text("from small"))]).await;
        let mut settings = settings("cliproxy", &main.url, "big");
        set_url(&mut settings, "custom", &other.url);
        settings
            .post_process_api_keys
            .insert("cliproxy".to_string(), "main-key".to_string());
        let text = run(
            &Cooldown::new(COOLDOWN),
            &settings,
            Some(&fallback("custom", "small")),
        )
        .await;
        assert_eq!(text.as_deref(), Some("from small"));
        assert_eq!(
            main.seen()[0].authorization.as_deref(),
            Some("Bearer main-key")
        );
        assert_eq!(other.seen()[0].authorization, None);
    }

    #[tokio::test]
    async fn a_public_proxy_address_without_a_key_is_refused_as_fallback_too() {
        let main = Server::start(&[("big", Status(502))]).await;
        let mut settings = settings("custom", &main.url, "big");
        set_url(&mut settings, "cliproxy", "http://proxy.invalid/v1");
        let started = Instant::now();
        let selected = fallback("cliproxy", "small").select(&settings).unwrap();
        assert_eq!(answer(&selected, TEXT, BUDGET, None).await, None);
        // Refused before any lookup or connection.
        assert!(started.elapsed() < Duration::from_millis(50));
        let text = run(
            &Cooldown::new(COOLDOWN),
            &settings,
            Some(&fallback("cliproxy", "small")),
        )
        .await;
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
        assert!(!cfg.live_preview);

        let cfg = AtypeConfig {
            llm_fallback: Some(fallback("cliproxy", "small")),
            ..cfg
        };
        let saved = serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<AtypeConfig>(&saved).unwrap(), cfg);
    }
}
