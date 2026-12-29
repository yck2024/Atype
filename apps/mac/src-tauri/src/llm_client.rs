use crate::atype::attempts::{ErrorKind, Why};
use crate::atype::request_fields::{self, Exchange};
use crate::settings::PostProcessProvider;
use log::{debug, error, info};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE, REFERER, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::error::Error as StdError;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Debug, Serialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Debug, Serialize)]
struct JsonSchema {
    name: String,
    strict: bool,
    schema: Value,
}

#[derive(Debug, Serialize)]
struct ResponseFormat {
    #[serde(rename = "type")]
    format_type: String,
    json_schema: JsonSchema,
}

#[derive(Debug, Serialize, Clone, Default, PartialEq)]
struct ReasoningConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclude: Option<bool>,
}

/// Request fields used to ask an endpoint to skip reasoning/thinking.
/// Providers disagree on the field name and accepted values, so at most one of
/// these is set per request (see `reasoning_disable_params`).
#[derive(Debug, Serialize, Clone, Default, PartialEq)]
struct ReasoningParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Value>,
}

impl ReasoningParams {
    fn is_empty(&self) -> bool {
        self.reasoning_effort.is_none() && self.reasoning.is_none() && self.thinking.is_none()
    }
}

/// Pick the reasoning-disable request fields an endpoint understands. Atype
/// only rewrites text, where thinking adds seconds and little else, so every
/// request asks for none, or the least on offer (ADR 0005). Unknown endpoints
/// get the common OpenAI-style field; if they reject it, the request is retried
/// without it (see `send_chat_completion_with_schema`).
fn reasoning_disable_params(provider: &PostProcessProvider, model: &str) -> ReasoningParams {
    let base_url = provider.base_url.to_lowercase();
    let anthropic = provider.id == "anthropic" || base_url.contains("api.anthropic.com");
    let gemini = provider.id == "gemini" || base_url.contains("generativelanguage.googleapis.com");
    // DeepSeek rejects reasoning_effort "none" and Anthropic's compatible
    // endpoint ignores it; both take `thinking` instead:
    // https://api-docs.deepseek.com/guides/thinking_mode
    // https://platform.claude.com/docs/en/api/openai-sdk
    if base_url.contains("api.deepseek.com") || anthropic {
        ReasoningParams {
            thinking: Some(serde_json::json!({ "type": "disabled" })),
            ..Default::default()
        }
    } else if provider.id == "openrouter" {
        // OpenRouter nested object; exclude:true also keeps reasoning text out
        // of the response so it can't pollute structured-output JSON parsing
        ReasoningParams {
            reasoning: Some(ReasoningConfig {
                effort: Some("none".to_string()),
                exclude: Some(true),
            }),
            ..Default::default()
        }
    } else {
        // On Gemini only 2.5 models can turn thinking off:
        // https://ai.google.dev/gemini-api/docs/openai
        let effort = if gemini && !model.to_lowercase().contains("gemini-2.5") {
            "minimal"
        } else {
            "none"
        };
        ReasoningParams {
            reasoning_effort: Some(effort.to_string()),
            ..Default::default()
        }
    }
}

/// Endpoints (base_url|model) that rejected the reasoning-disable fields with a
/// 4xx. Remembered for the lifetime of the process so every dictation after the
/// first skips the doomed attempt and goes straight to a plain request.
fn reasoning_rejections() -> &'static Mutex<HashSet<String>> {
    static REJECTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    REJECTED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn endpoint_key(provider: &PostProcessProvider, model: &str) -> String {
    format!("{}|{}", provider.base_url.trim_end_matches('/'), model)
}

fn is_known_rejected(key: &str) -> bool {
    reasoning_rejections()
        .lock()
        .map(|set| set.contains(key))
        .unwrap_or(false)
}

fn remember_rejection(key: String) {
    if let Ok(mut set) = reasoning_rejections().lock() {
        set.insert(key);
    }
}

#[derive(Debug, Serialize)]
struct ChatCompletionRequest {
    model: String,
    messages: Vec<ChatMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat>,
    #[serde(flatten)]
    reasoning: ReasoningParams,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessageResponse,
    /// Atype: `length` = cut off. Any value, so that no answer is refused.
    #[serde(default)]
    finish_reason: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct ChatMessageResponse {
    content: Option<String>,
}

/// Build headers for API requests based on provider type
fn build_headers(provider: &PostProcessProvider, api_key: &str) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();

    // Common headers
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        REFERER,
        HeaderValue::from_static("https://github.com/cjpais/Handy"),
    );
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static("Handy/1.0 (+https://github.com/cjpais/Handy)"),
    );
    headers.insert("X-Title", HeaderValue::from_static("Atype"));

    // Provider-specific auth headers
    if !api_key.is_empty() {
        if provider.id == "anthropic" {
            headers.insert(
                "x-api-key",
                HeaderValue::from_str(api_key)
                    .map_err(|e| format!("Invalid API key header value: {}", e))?,
            );
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        } else {
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {}", api_key))
                    .map_err(|e| format!("Invalid authorization header value: {}", e))?,
            );
        }
    }

    Ok(headers)
}

/// Per-call choices for a chat completion request.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChatOptions<'a> {
    /// Give up on connecting (DNS, TCP and TLS) after this long. `None` = no
    /// limit of its own.
    pub connect_timeout: Option<Duration>,
    /// Atype: the user's own request parameters, and a note of what came back.
    pub exchange: Option<&'a Exchange>,
}

/// Create an HTTP client with provider-specific headers
fn create_client(
    provider: &PostProcessProvider,
    api_key: &str,
    connect_timeout: Option<Duration>,
) -> Result<reqwest::Client, String> {
    let headers = build_headers(provider, api_key)?;
    let mut builder = reqwest::Client::builder().default_headers(headers);
    if let Some(limit) = connect_timeout {
        builder = builder.connect_timeout(limit);
    }
    builder
        .build()
        .map_err(|e| report_reqwest_error("Failed to build HTTP client", &e))
}

/// Format a bounded error source chain.
///
/// `reqwest::Error`'s Display implementation intentionally gives only a short
/// summary. Nested causes contain the useful transport details, such as a
/// certificate validation failure, an HTTP/2 error, or a connection reset.
/// Callers must skip source types whose Display text can quote payload data.
fn error_source_chain(error: &(dyn StdError + 'static)) -> Vec<String> {
    let mut causes = Vec::new();
    let mut source = error.source();

    // Defensive cap in case a third-party error exposes a cyclic source chain.
    for _ in 0..16 {
        let Some(cause) = source else {
            break;
        };
        causes.push(cause.to_string());
        source = cause.source();
    }

    causes
}

fn reqwest_error_kinds(error: &reqwest::Error) -> String {
    let mut kinds = Vec::new();

    if error.is_builder() {
        kinds.push("builder");
    }
    if error.is_connect() {
        kinds.push("connect");
    }
    if error.is_request() {
        kinds.push("request");
    }
    if error.is_redirect() {
        kinds.push("redirect");
    }
    if error.is_timeout() {
        kinds.push("timeout");
    }
    if error.is_status() {
        kinds.push("status");
    }
    if error.is_body() {
        kinds.push("body");
    }
    if error.is_decode() {
        kinds.push("decode");
    }
    if error.is_upgrade() {
        kinds.push("upgrade");
    }

    if kinds.is_empty() {
        "unknown".to_string()
    } else {
        kinds.join(", ")
    }
}

fn sanitized_url(url: &reqwest::Url) -> String {
    let mut url = url.clone();

    // Custom endpoints should not contain credentials or query-string tokens,
    // but omit them from diagnostics in case one does.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);

    url.to_string()
}

pub(crate) fn sanitized_url_for_log(url: &str) -> String {
    reqwest::Url::parse(url)
        .map(|url| sanitized_url(&url))
        // Do not echo an invalid URL: the parse failure might have been caused
        // by sensitive data entered in the custom endpoint field.
        .unwrap_or_else(|_| "<invalid URL>".to_string())
}

fn report_reqwest_error(context: &str, error: &reqwest::Error) -> String {
    let kinds = reqwest_error_kinds(error);
    let url = error
        .url()
        .map(sanitized_url)
        .map(|url| format!(", url: {url}"))
        .unwrap_or_default();

    // serde_json's error text can quote values from a malformed response. That
    // response may contain transcription content, so retain the useful decode
    // classification but never put its nested source in logs or UI errors.
    let causes = if error.is_decode() {
        Vec::new()
    } else {
        error_source_chain(error)
    };
    let cause_details = if !causes.is_empty() {
        format!(": caused by: {}", causes.join(" -> "))
    } else if error.url().is_none() {
        // Reqwest's short Display text is safe when it cannot append a raw URL.
        format!(": {error}")
    } else {
        // The sanitized URL is already included above. Avoid formatting the
        // original error because its Display implementation includes the raw URL.
        String::new()
    };

    let details = format!("{context} (kind: {kinds}{url}){cause_details}");
    error!("{details}");
    details
}

/// The machine-readable part of an API error body (`error.type`, `.code`,
/// `.status`), for logs. The free-text message is left out because servers may
/// quote the request (dictated text) or the API key in it.
pub(crate) fn error_codes(body: &str) -> Vec<String> {
    let parsed: Value = serde_json::from_str(body).unwrap_or_default();
    // Atype: Gemini answers with an array.
    let parsed = parsed.as_array().and_then(|a| a.first()).unwrap_or(&parsed);
    let error = parsed.get("error").unwrap_or(parsed);
    ["type", "code", "status"]
        .iter()
        .filter_map(|field| match error.get(field)? {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s)
                if (1..=48).contains(&s.len())
                    && s.chars().all(|c| c.is_ascii_alphabetic() || c == '_') =>
            {
                Some(s.clone())
            }
            _ => None,
        })
        .collect()
}

fn api_error_codes(body: &str) -> String {
    let codes = error_codes(body);
    if codes.is_empty() {
        "no error code".to_string()
    } else {
        codes.join(", ")
    }
}

/// A failed chat completion. The message is for the log, `why` for the history.
#[derive(Debug)]
pub struct ChatError {
    pub why: Why,
    message: String,
}

impl std::fmt::Display for ChatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl ChatError {
    fn request(context: &str, error: &reqwest::Error) -> Self {
        // A connection that timed out counts as "could not connect".
        let kind = if error.is_builder() {
            ErrorKind::NotSetUp
        } else if error.is_connect() {
            ErrorKind::Connect
        } else if error.is_timeout() {
            ErrorKind::Timeout
        } else if error.is_decode() {
            ErrorKind::Unusable
        } else {
            ErrorKind::Connect
        };
        Self {
            why: (kind, None),
            message: report_reqwest_error(context, error),
        }
    }
}

/// Send a chat completion request to an OpenAI-compatible API
/// Returns Ok(Some(content)) on success, Ok(None) if response has no content,
/// or Err on actual errors (HTTP, parsing, etc.)
pub async fn send_chat_completion(
    provider: &PostProcessProvider,
    api_key: String,
    model: &str,
    prompt: String,
    options: ChatOptions<'_>,
) -> Result<Option<String>, ChatError> {
    send_chat_completion_with_schema(provider, api_key, model, prompt, None, None, options).await
}

/// Send a chat completion request with structured output support.
/// When json_schema is provided, uses structured outputs mode.
/// system_prompt is used as the system message when provided.
///
/// The request carries the reasoning-disable fields the endpoint is expected to
/// understand. Not every model behind an endpoint accepts them, so a 400/422
/// answer to such a request triggers one retry without the fields, and the
/// rejection is remembered per (base_url, model) so later requests skip the
/// failing attempt entirely.
pub async fn send_chat_completion_with_schema(
    provider: &PostProcessProvider,
    api_key: String,
    model: &str,
    user_content: String,
    system_prompt: Option<String>,
    json_schema: Option<Value>,
    options: ChatOptions<'_>,
) -> Result<Option<String>, ChatError> {
    let base_url = provider.base_url.trim_end_matches('/');
    let url = format!("{}/chat/completions", base_url);

    debug!(
        "Sending chat completion request to: {}",
        sanitized_url_for_log(&url)
    );

    let client = create_client(provider, &api_key, options.connect_timeout).map_err(|message| {
        ChatError {
            why: (ErrorKind::NotSetUp, None),
            message,
        }
    })?;

    // Build messages vector
    let mut messages = Vec::new();

    // Add system prompt if provided
    if let Some(system) = system_prompt {
        messages.push(ChatMessage {
            role: "system".to_string(),
            content: system,
        });
    }

    // Add user message
    messages.push(ChatMessage {
        role: "user".to_string(),
        content: user_content,
    });

    // Build response_format if schema is provided
    let response_format = json_schema.map(|schema| ResponseFormat {
        format_type: "json_schema".to_string(),
        json_schema: JsonSchema {
            name: "transcription_output".to_string(),
            strict: true,
            schema,
        },
    });

    let key = endpoint_key(provider, model);
    let reasoning = if is_known_rejected(&key) {
        ReasoningParams::default()
    } else {
        reasoning_disable_params(provider, model)
    };

    let mut request_body = ChatCompletionRequest {
        model: model.to_string(),
        messages,
        stream: false,
        response_format,
        reasoning,
    };

    // Atype: the user's own request parameters take another way, with its own
    // retries. Without them the request is serialized as before.
    let exchange = options.exchange.filter(|e| e.fields().is_some());
    let mut sent_fields = false;
    let mut response = match exchange {
        Some(exchange) => {
            let thinking = std::mem::take(&mut request_body.reasoning);
            let sent = request_fields::send(
                &client,
                &url,
                serde_json::to_value(&request_body).unwrap_or_default(),
                serde_json::to_value(&thinking).unwrap_or_default(),
                exchange,
                &key,
            )
            .await
            .map_err(|e| ChatError::request("HTTP request failed", &e))?;
            if sent.thinking_refused && sent.response.status().is_success() {
                remember_rejection(key.clone());
            }
            sent_fields = sent.with_fields;
            sent.response
        }
        None => client
            .post(&url)
            .json(&request_body)
            .send()
            .await
            .map_err(|e| ChatError::request("HTTP request failed", &e))?,
    };
    let mut status = response.status();
    debug!(
        "Chat completion response received with status {} over {:?} from {}",
        status,
        response.version(),
        sanitized_url(response.url())
    );

    // A 400/422 on a request carrying reasoning-disable fields is almost always
    // the endpoint rejecting those fields — retry once without them.
    if !status.is_success()
        && matches!(status.as_u16(), 400 | 422)
        && !request_body.reasoning.is_empty()
    {
        let error_text = response.text().await.unwrap_or_else(|e| {
            report_reqwest_error("Failed to read reasoning rejection response", &e)
        });
        info!(
            "Endpoint rejected request with reasoning disabled (status {}): {}. Retrying without reasoning fields",
            status,
            api_error_codes(&error_text)
        );

        request_body.reasoning = ReasoningParams::default();
        response = client
            .post(&url)
            .json(&request_body)
            .send()
            .await
            .map_err(|e| ChatError::request("HTTP retry failed", &e))?;
        status = response.status();
        debug!(
            "Chat completion retry response received with status {} over {:?} from {}",
            status,
            response.version(),
            sanitized_url(response.url())
        );

        if status.is_success() {
            info!(
                "Retry without reasoning fields succeeded; '{}' (model '{}') will skip them from now on",
                sanitized_url_for_log(base_url), model
            );
            remember_rejection(key);
        }
    }

    if !status.is_success() {
        let error_text = response
            .text()
            .await
            .unwrap_or_else(|e| report_reqwest_error("Failed to read API error response", &e));
        if let Some(exchange) = options.exchange {
            exchange.failed(&error_text);
        }
        return Err(ChatError {
            why: (ErrorKind::Http, Some(status.as_u16())),
            message: format!(
                "API request failed with status {}: {}",
                status,
                api_error_codes(&error_text)
            ),
        });
    }

    let completion: ChatCompletionResponse = response
        .json()
        .await
        .map_err(|e| ChatError::request("Failed to parse API response", &e))?;

    // Atype: a small limit of the user's own must not paste half a dictation.
    let cut_off = completion.choices.first().is_some_and(|choice| {
        choice.finish_reason.as_ref().and_then(Value::as_str) == Some("length")
    });
    if let Some(exchange) = exchange.filter(|_| sent_fields && cut_off) {
        exchange.cut_off();
        return Err(ChatError {
            why: (ErrorKind::Unusable, None),
            message: "The answer was cut off at the length limit".to_string(),
        });
    }

    Ok(completion
        .choices
        .first()
        .and_then(|choice| choice.message.content.clone()))
}

/// Fetch available models from an OpenAI-compatible API
/// Returns a list of model IDs
pub async fn fetch_models(
    provider: &PostProcessProvider,
    api_key: String,
) -> Result<Vec<String>, String> {
    let base_url = provider.base_url.trim_end_matches('/');
    let url = format!("{}/models", base_url);

    debug!("Fetching models from: {}", sanitized_url_for_log(&url));

    let client = create_client(provider, &api_key, None)?;

    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| report_reqwest_error("Failed to fetch models", &e))?;

    let status = response.status();
    debug!(
        "Model list response received with status {} over {:?} from {}",
        status,
        response.version(),
        sanitized_url(response.url())
    );
    if !status.is_success() {
        let error_text = response
            .text()
            .await
            .unwrap_or_else(|e| report_reqwest_error("Failed to read model list error", &e));
        return Err(format!(
            "Model list request failed ({}): {}",
            status, error_text
        ));
    }

    let parsed: serde_json::Value = response
        .json()
        .await
        .map_err(|e| report_reqwest_error("Failed to parse model list response", &e))?;

    let mut models = Vec::new();

    // Handle OpenAI format: { data: [ { id: "..." }, ... ] }
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        for entry in data {
            if let Some(id) = entry.get("id").and_then(|i| i.as_str()) {
                models.push(id.to_string());
            } else if let Some(name) = entry.get("name").and_then(|n| n.as_str()) {
                models.push(name.to_string());
            }
        }
    }
    // Handle array format: [ "model1", "model2", ... ]
    else if let Some(array) = parsed.as_array() {
        for entry in array {
            if let Some(model) = entry.as_str() {
                models.push(model.to_string());
            }
        }
    }

    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Debug)]
    struct TestError {
        message: &'static str,
        source: Option<Box<TestError>>,
    }

    impl fmt::Display for TestError {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(self.message)
        }
    }

    impl StdError for TestError {
        fn source(&self) -> Option<&(dyn StdError + 'static)> {
            self.source
                .as_deref()
                .map(|source| source as &(dyn StdError + 'static))
        }
    }

    fn provider(id: &str, base_url: &str) -> PostProcessProvider {
        PostProcessProvider {
            id: id.to_string(),
            label: id.to_string(),
            base_url: base_url.to_string(),
            allow_base_url_edit: true,
            models_endpoint: None,
            supports_structured_output: false,
        }
    }

    fn request_json(reasoning: ReasoningParams) -> Value {
        let request = ChatCompletionRequest {
            model: "test-model".to_string(),
            messages: vec![ChatMessage {
                role: "user".to_string(),
                content: "hi".to_string(),
            }],
            stream: false,
            response_format: None,
            reasoning,
        };
        serde_json::to_value(&request).unwrap()
    }

    async fn serve_one_response(status: &str, body: &str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );

        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request).await.unwrap();
            stream.write_all(response.as_bytes()).await.unwrap();
        });

        format!("http://{address}")
    }

    #[test]
    fn error_source_chain_includes_all_nested_causes() {
        let error = TestError {
            message: "request failed",
            source: Some(Box::new(TestError {
                message: "TLS handshake failed",
                source: Some(Box::new(TestError {
                    message: "unknown certificate authority",
                    source: None,
                })),
            })),
        };

        assert_eq!(
            error_source_chain(&error),
            vec!["TLS handshake failed", "unknown certificate authority"]
        );
    }

    #[test]
    fn log_url_sanitization_removes_credentials_and_tokens() {
        let url = "https://user:password@example.com/v1/models?api_key=secret#private";
        assert_eq!(sanitized_url_for_log(url), "https://example.com/v1/models");
    }

    #[test]
    fn invalid_log_urls_are_not_echoed() {
        assert_eq!(
            sanitized_url_for_log("not a URL containing secret"),
            "<invalid URL>"
        );
    }

    #[tokio::test]
    async fn decode_error_does_not_echo_response_values() {
        let base_url =
            serve_one_response("200 OK", r#"{"choices":"PRIVATE TRANSCRIPTION CONTENT"}"#).await;
        let error = reqwest::get(base_url)
            .await
            .unwrap()
            .json::<ChatCompletionResponse>()
            .await
            .unwrap_err();

        let details = report_reqwest_error("Failed to parse API response", &error);
        assert!(details.contains("kind: decode"));
        assert!(!details.contains("PRIVATE TRANSCRIPTION CONTENT"));
    }

    #[tokio::test]
    async fn raw_error_url_is_not_reintroduced_without_a_source() {
        let base_url = serve_one_response("400 Bad Request", "bad request").await;
        let error = reqwest::get(format!(
            "{base_url}/private?api_key=SECRET_QUERY_TOKEN#private"
        ))
        .await
        .unwrap()
        .error_for_status()
        .unwrap_err();

        let details = report_reqwest_error("Request failed", &error);
        assert!(details.contains(&format!("url: {base_url}/private")));
        assert!(!details.contains("SECRET_QUERY_TOKEN"));
        assert!(!details.contains("#private"));
    }

    #[test]
    fn api_error_codes_leave_out_free_text() {
        let body = r#"{"error":{"message":"bad input: PRIVATE TEXT, key sk-secret",
            "type":"invalid_request_error","code":400,"status":"not a code: PRIVATE"}}"#;
        assert_eq!(api_error_codes(body), "invalid_request_error, 400");
        assert_eq!(api_error_codes("PRIVATE TEXT"), "no error code");
        assert_eq!(api_error_codes(r#"["PRIVATE"]"#), "no error code");
    }

    #[test]
    fn requests_explicitly_disable_streaming() {
        let json = request_json(ReasoningParams::default());
        assert_eq!(json["stream"], false);
    }

    #[test]
    fn default_reasoning_params_serialize_to_no_fields() {
        let json = request_json(ReasoningParams::default());
        assert!(json.get("reasoning_effort").is_none());
        assert!(json.get("reasoning").is_none());
        assert!(json.get("thinking").is_none());
    }

    /// The fields `reasoning_disable_params` adds to a request.
    fn no_thinking(id: &str, base_url: &str, model: &str) -> Value {
        serde_json::to_value(reasoning_disable_params(&provider(id, base_url), model)).unwrap()
    }

    #[test]
    fn openai_style_endpoints_use_top_level_reasoning_effort() {
        for (id, base_url) in [
            ("custom", "http://localhost:11434/v1"),
            ("cliproxy", "http://127.0.0.1:8317/v1"),
            ("groq", "https://api.groq.com/openai/v1"),
        ] {
            assert_eq!(
                no_thinking(id, base_url, "some-model"),
                serde_json::json!({ "reasoning_effort": "none" }),
                "{id}"
            );
        }
    }

    #[test]
    fn anthropic_uses_thinking_disabled() {
        for id in ["anthropic", "custom"] {
            assert_eq!(
                no_thinking(id, "https://api.anthropic.com/v1", "claude-haiku-4-5"),
                serde_json::json!({ "thinking": { "type": "disabled" } }),
                "{id}"
            );
        }
    }

    #[test]
    fn gemini_is_asked_for_the_least_thinking_each_model_takes() {
        let base_url = "https://generativelanguage.googleapis.com/v1beta/openai";
        for model in ["gemini-2.5-flash", "models/gemini-2.5-flash-lite"] {
            assert_eq!(
                no_thinking("gemini", base_url, model),
                serde_json::json!({ "reasoning_effort": "none" }),
                "{model}"
            );
        }
        for model in [
            "models/gemini-3.1-flash-lite",
            "gemini-4-carbon",
            "gemini-flash-latest",
        ] {
            for id in ["gemini", "custom"] {
                assert_eq!(
                    no_thinking(id, base_url, model),
                    serde_json::json!({ "reasoning_effort": "minimal" }),
                    "{id} {model}"
                );
            }
        }
    }

    #[test]
    fn openrouter_uses_nested_reasoning_object() {
        let params = reasoning_disable_params(
            &provider("openrouter", "https://openrouter.ai/api/v1"),
            "some-model",
        );
        let json = request_json(params);
        assert!(json.get("reasoning_effort").is_none());
        assert_eq!(json["reasoning"]["effort"], "none");
        assert_eq!(json["reasoning"]["exclude"], true);
        assert!(json.get("thinking").is_none());
    }

    #[test]
    fn deepseek_base_url_uses_thinking_disabled() {
        let params = reasoning_disable_params(
            &provider("custom", "https://api.deepseek.com"),
            "deepseek-chat",
        );
        let json = request_json(params);
        assert!(json.get("reasoning_effort").is_none());
        assert!(json.get("reasoning").is_none());
        assert_eq!(json["thinking"]["type"], "disabled");
    }

    #[test]
    fn reasoning_params_is_empty_tracks_all_fields() {
        assert!(ReasoningParams::default().is_empty());
        assert!(!ReasoningParams {
            reasoning_effort: Some("none".to_string()),
            ..Default::default()
        }
        .is_empty());
        assert!(!ReasoningParams {
            thinking: Some(serde_json::json!({ "type": "disabled" })),
            ..Default::default()
        }
        .is_empty());
    }

    #[tokio::test]
    async fn a_refused_field_is_retried_without_it_and_not_sent_again() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let server_seen = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let body: Value = loop {
                    let mut chunk = [0_u8; 4096];
                    let n = stream.read(&mut chunk).await.unwrap();
                    assert!(n > 0, "request cut short");
                    request.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&request);
                    if let Some((_, body)) = text.split_once("\r\n\r\n") {
                        if let Ok(body) = serde_json::from_str(body) {
                            break body;
                        }
                    }
                };
                let asked = !body["reasoning_effort"].is_null();
                server_seen.lock().unwrap().push(asked);
                let (status, answer) = if asked {
                    ("400 Bad Request", "{}")
                } else {
                    ("200 OK", r#"{"choices":[{"message":{"content":"ok"}}]}"#)
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });

        let provider = provider("cliproxy", &base_url);
        for _ in 0..2 {
            let answer = send_chat_completion(
                &provider,
                String::new(),
                "refuses",
                "hi".to_string(),
                ChatOptions::default(),
            )
            .await
            .unwrap();
            assert_eq!(answer.as_deref(), Some("ok"));
        }
        // Asked, retried without; the second dictation goes straight through.
        assert_eq!(*seen.lock().unwrap(), [true, false, false]);
    }

    #[test]
    fn rejection_memo_is_keyed_by_base_url_and_model() {
        let deepseek = provider("custom", "https://api.deepseek.com/");
        let key = endpoint_key(&deepseek, "deepseek-chat");
        assert_eq!(key, "https://api.deepseek.com|deepseek-chat");
        assert!(!is_known_rejected(&key));
        remember_rejection(key.clone());
        assert!(is_known_rejected(&key));
        // A different model on the same endpoint is tracked separately
        assert!(!is_known_rejected(&endpoint_key(&deepseek, "other-model")));
    }
}
