//! The user's own request parameters for the LLM step: a small JSON object per
//! provider, one set for the main model and one for the fallback, added to the
//! request as written. See `docs/adr/0006-own-request-parameters.md`.

use crate::settings::PostProcessProvider;
use log::{debug, info};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use specta::Type;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The longest text that is used.
pub const MAX_CHARS: usize = 2000;

/// The object added to a request.
pub type Fields = Map<String, Value>;

/// Names Atype sets itself, or that stand in for one of them.
const PROTECTED: [&str; 5] = ["model", "models", "messages", "prompt", "stream"];
/// Names that say how to think.
const THINKING: [&str; 5] = [
    "reasoning_effort",
    "reasoning",
    "thinking",
    "enable_thinking",
    "think",
];
/// Containers that may say it further down.
const THINKING_INSIDE: [&str; 2] = ["chat_template_kwargs", "extra_body"];
/// The cap of the "answer limit" example: far more than a dictation needs.
const EXAMPLE_LIMIT: u32 = 4096;

/// Why a text is not used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Problem {
    TooLong {
        max: u32,
    },
    Syntax {
        line: u32,
        column: u32,
        hint: Hint,
    },
    NotObject,
    /// A name with anything but ASCII letters, digits, `_`, `.` and `-`.
    BadName {
        name: String,
    },
    /// A name Atype sets itself.
    Protected {
        name: String,
    },
}

/// What most likely went wrong in text that is not JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Hint {
    Unfinished,
    TrailingComma,
    NameQuotes,
    Colon,
    Comma,
    Value,
    /// Curly quotes or full-width punctuation.
    Punctuation,
    Other,
}

/// The object `text` stands for; `None` when it adds nothing.
pub fn parse(text: &str) -> Result<Option<Fields>, Problem> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if text.chars().count() > MAX_CHARS {
        return Err(Problem::TooLong {
            max: MAX_CHARS as u32,
        });
    }
    let value = serde_json::from_str(text).map_err(|e| syntax_problem(text, &e))?;
    let Value::Object(fields) = value else {
        return Err(Problem::NotObject);
    };
    for name in fields.keys() {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
        if name.is_empty() || !name.chars().all(plain) {
            return Err(Problem::BadName { name: name.clone() });
        }
        if PROTECTED.iter().any(|p| name.eq_ignore_ascii_case(p)) {
            return Err(Problem::Protected { name: name.clone() });
        }
    }
    Ok((!fields.is_empty()).then_some(fields))
}

/// Where and what, from serde's description of the mistake.
fn syntax_problem(text: &str, error: &serde_json::Error) -> Problem {
    let message = error.to_string();
    let says = |part: &str| message.starts_with(part);
    let hint = if has_typed_punctuation(text) {
        Hint::Punctuation
    } else if error.is_eof() {
        Hint::Unfinished
    } else if says("trailing comma") {
        Hint::TrailingComma
    } else if says("key must be a string") {
        Hint::NameQuotes
    } else if says("expected `:`") {
        Hint::Colon
    } else if says("expected `,`") {
        Hint::Comma
    } else if says("expected value") || says("expected ident") || says("invalid number") {
        Hint::Value
    } else {
        Hint::Other
    };
    // serde counts bytes; the user counts characters.
    let line = text.lines().nth(error.line().saturating_sub(1));
    let column = line.map_or(1, |line| {
        line.char_indices()
            .take_while(|(at, _)| *at < error.column())
            .count()
    });
    Problem::Syntax {
        line: error.line() as u32,
        column: column.max(1) as u32,
        hint,
    }
}

/// Curly or full-width punctuation where JSON wants the plain one.
fn has_typed_punctuation(text: &str) -> bool {
    let (mut quoted, mut escaped) = (false, false);
    for c in text.chars() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if !quoted && "“”‘’：，｛｝［］".contains(c) {
            return true;
        }
    }
    false
}

/// Whether `text` looks like it holds a key, which does not belong here.
pub fn looks_like_key(text: &str) -> bool {
    let token = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    // A key by its start, at the start of a word ("task-runner" is not one).
    let value = ["sk-", "sk_", "gsk_", "AIza"].iter().any(|prefix| {
        text.match_indices(prefix).any(|(at, _)| {
            !text[..at].chars().next_back().is_some_and(token)
                && text[at + prefix.len()..]
                    .chars()
                    .take_while(|c| token(*c))
                    .count()
                    >= 8
        })
    });
    let lower = text.to_ascii_lowercase();
    let name = [
        "api_key",
        "apikey",
        "api-key",
        "x-api-key",
        "x-goog-api-key",
        "authorization",
        "access_token",
        "secret",
        "password",
    ]
    .iter()
    .any(|name| {
        let quoted = format!("\"{name}\"");
        lower
            .match_indices(&quoted)
            .any(|(at, _)| lower[at + quoted.len()..].trim_start().starts_with(':'))
    });
    value || name || lower.contains("bearer ")
}

/// What is saved for one provider.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Type)]
#[serde(default)]
pub struct SavedFields {
    /// As typed, usable or not.
    pub text: String,
    /// The last usable text: what is sent.
    pub used: Option<String>,
}

/// [`SavedFields`] by provider id. `Debug` never shows the content.
#[derive(Clone, Default, Serialize, PartialEq, Eq, Type)]
pub struct FieldsByProvider(BTreeMap<String, SavedFields>);

impl FieldsByProvider {
    pub fn get(&self, provider: &str) -> SavedFields {
        self.0.get(provider).cloned().unwrap_or_default()
    }

    /// Keep `text` for `provider`; true when what is sent changed.
    pub fn save(&mut self, provider: &str, text: &str) -> bool {
        let before = self.used(provider);
        if text.trim().is_empty() {
            self.0.remove(provider);
        } else {
            let used = match parse(text) {
                Ok(fields) => fields.map(|_| text.to_string()),
                Err(_) => self.get(provider).used,
            };
            let text = text.to_string();
            self.0
                .insert(provider.to_string(), SavedFields { text, used });
        }
        before != self.used(provider)
    }

    /// What is sent for `provider`.
    pub fn used(&self, provider: &str) -> Option<Fields> {
        let used = self.0.get(provider)?.used.as_deref()?;
        parse(used).ok().flatten()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SavedFields {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl std::fmt::Debug for FieldsByProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// A wrong value in `atype.json` reads as nothing saved, so it does not reset
/// the rest of the file (and serde's error cannot quote the content).
impl<'de> Deserialize<'de> for FieldsByProvider {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(Self(serde_json::from_value(value).unwrap_or_default()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ExampleId {
    NoThinking,
    LowThinking,
    NoThinkingVllm,
    AnswerLimit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Example {
    pub id: ExampleId,
    pub json: String,
}

/// The ready examples for `provider` at its address, with `model` chosen.
pub fn examples(provider: &PostProcessProvider, model: &str) -> Vec<Example> {
    use serde_json::json;
    use ExampleId::*;

    if provider.id == crate::settings::APPLE_INTELLIGENCE_PROVIDER_ID {
        return Vec::new();
    }
    let url = provider.base_url.to_lowercase();
    let at = |id: &str, host: &str| provider.id == id || url.contains(host);
    let none = || json!({ "reasoning_effort": "none" });
    let low = || json!({ "reasoning_effort": "low" });
    let limit = |name: &str| json!({ name: EXAMPLE_LIMIT });

    let list = if at("anthropic", "api.anthropic.com") || url.contains("api.deepseek.com") {
        vec![
            (NoThinking, json!({ "thinking": { "type": "disabled" } })),
            (AnswerLimit, limit("max_tokens")),
        ]
    } else if at("openrouter", "openrouter.ai") {
        let effort = |effort: &str| json!({ "reasoning": { "effort": effort, "exclude": true } });
        vec![
            (NoThinking, effort("none")),
            (LowThinking, effort("low")),
            (AnswerLimit, limit("max_tokens")),
        ]
    } else if at("gemini", "generativelanguage.googleapis.com") {
        // Only 2.5 models can turn thinking off (ADR 0005).
        let off = model.to_lowercase().contains("gemini-2.5");
        off.then(|| (NoThinking, none()))
            .into_iter()
            .chain([(LowThinking, low())])
            .collect()
    } else if at("groq", "api.groq.com") || at("cliproxy", "api.openai.com") {
        vec![
            (NoThinking, none()),
            (LowThinking, low()),
            (AnswerLimit, limit("max_completion_tokens")),
        ]
    } else {
        // Ollama, vLLM and other OpenAI-compatible servers.
        vec![
            (NoThinking, none()),
            (
                NoThinkingVllm,
                json!({ "chat_template_kwargs": { "enable_thinking": false } }),
            ),
            (AnswerLimit, limit("max_tokens")),
        ]
    };
    list.into_iter()
        .map(|(id, value)| Example {
            id,
            json: value.to_string(),
        })
        .collect()
}

/// Whether the object says how to think, so Atype leaves its own field out.
pub fn takes_over_thinking(fields: &Fields) -> bool {
    let is_one_of = |name: &str, list: &[&str]| list.iter().any(|l| name.eq_ignore_ascii_case(l));
    fields.iter().any(|(name, value)| {
        is_one_of(name, &THINKING)
            || is_one_of(name, &THINKING_INSIDE) && {
                let inside = value.to_string().to_lowercase();
                inside.contains("think") || inside.contains("reasoning")
            }
    })
}

/// The part of an error answer that is safe to keep: its machine codes, and
/// which of the user's own names the server's message mentions.
pub fn refusal_reason(body: &str, fields: Option<&Fields>) -> Option<String> {
    let mut codes = crate::llm_client::error_codes(body);
    // The status is shown already.
    codes.retain(|code| !code.chars().all(|c| c.is_ascii_digit()));
    let mut names = Vec::new();
    if let Some(fields) = fields {
        let message = server_message(body);
        collect_names(fields, &mut names);
        names.retain(|name| {
            (2..=40).contains(&name.len()) && !looks_like_key(name) && has_word(&message, name)
        });
        names.truncate(3);
    }
    let names: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    let parts: Vec<String> = [codes.join(", "), names.join(", ")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Where a server says what was wrong. Only searched for the user's own names,
/// never kept.
fn server_message(body: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return body.to_string();
    };
    let first = parsed.as_array().and_then(|a| a.first()).unwrap_or(&parsed);
    let error = first.get("error").unwrap_or(first);
    let mut message = String::new();
    for part in [
        Some(error),
        error.get("message"),
        error.get("param"),
        error.get("detail"),
    ]
    .into_iter()
    .flatten()
    {
        collect_text(part, &mut message);
    }
    message
}

/// The strings of `value`; of an object only when it is a list's item.
fn collect_text(value: &Value, into: &mut String) {
    match value {
        Value::String(text) => {
            into.push_str(text);
            into.push(' ');
        }
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::Object(object) => object.values().for_each(|v| collect_text(v, into)),
                    other => collect_text(other, into),
                }
            }
        }
        _ => {}
    }
}

fn collect_names<'a>(fields: &'a Fields, into: &mut Vec<&'a str>) {
    for (name, value) in fields {
        into.push(name);
        if let Value::Object(inner) = value {
            collect_names(inner, into);
        }
    }
}

fn has_word(text: &str, word: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(word).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(part)
            && !text[at + word.len()..].chars().next().is_some_and(part)
    })
}

/// What one attempt adds to Atype's request, and what came back of it.
pub struct Exchange {
    fields: Option<Fields>,
    note: Mutex<Note>,
}

/// Written while the request is under way, so it outlives a timeout.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Note {
    /// The safe part of a refusal, or `length` for an answer cut off.
    pub reason: Option<String>,
    /// The user's fields were refused with this status and left out.
    pub fields_refused: Option<u16>,
    /// The answer stopped at the length limit, so it is not used.
    pub cut_off: bool,
}

/// Never the content.
impl std::fmt::Debug for Exchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Exchange")
    }
}

impl Exchange {
    pub fn new(fields: Option<Fields>) -> Self {
        Self {
            fields,
            note: Mutex::default(),
        }
    }

    pub fn fields(&self) -> Option<&Fields> {
        self.fields.as_ref()
    }

    pub fn note(&self) -> Note {
        self.note_mut().clone()
    }

    fn note_mut(&self) -> MutexGuard<'_, Note> {
        self.note.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The request failed with `body` as its answer.
    pub fn failed(&self, body: &str) {
        self.note_mut().reason = refusal_reason(body, self.fields());
    }

    /// The answer was cut off at the length limit.
    pub fn cut_off(&self) {
        let mut note = self.note_mut();
        note.reason = Some("length".to_string());
        note.cut_off = true;
    }
}

/// Whether a request carries Atype's thinking field, and the user's fields.
type Shape = (bool, bool);

/// The order to try them in: without Atype's field before without the user's,
/// which win.
const SHAPES: [Shape; 4] = [(true, true), (false, true), (true, false), (false, false)];

#[derive(Clone, Default)]
struct Refused {
    shapes: HashSet<Shape>,
    /// Status and reason of the latest refusal of a request with the fields.
    fields: Option<(u16, Option<String>)>,
}

/// What an endpoint refused of a set of fields, for the lifetime of the app.
fn refused() -> MutexGuard<'static, HashMap<String, Refused>> {
    static REFUSED: OnceLock<Mutex<HashMap<String, Refused>>> = OnceLock::new();
    REFUSED
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The answer and what the request that got it carried.
pub struct Sent {
    pub response: reqwest::Response,
    pub with_fields: bool,
    /// Atype's thinking field was refused even without the user's fields.
    pub thinking_refused: bool,
}

/// Send `body` with Atype's `thinking` field and the user's fields. A 400 or
/// 422 is tried again with less, in the order of [`SHAPES`], so that the text
/// gets rewritten whichever was refused. A refusal is remembered at once, so
/// that a time budget that runs out does not mean the same tries next time, and
/// forgotten when even the last try is rejected: then they were not the
/// problem. A busy, failing or unreachable server says nothing either way.
pub async fn send(
    client: &reqwest::Client,
    url: &str,
    body: Value,
    thinking: Value,
    exchange: &Exchange,
    endpoint: &str,
) -> Result<Sent, reqwest::Error> {
    let fields = exchange.fields().cloned().unwrap_or_default();
    let object = |value: Value| match value {
        Value::Object(object) => object,
        _ => Map::new(),
    };
    let body = object(body);
    let thinking = object(thinking);
    let takeover = takes_over_thinking(&fields);
    let key = format!("{endpoint}|{}", Value::Object(fields.clone()));
    let known = refused().get(&key).cloned().unwrap_or_default();
    let all: Vec<Shape> = SHAPES
        .into_iter()
        .filter(|&(with_thinking, with_fields)| {
            // The user's own thinking field stands in for Atype's.
            !with_thinking || (!thinking.is_empty() && !(with_fields && takeover))
        })
        .collect();
    // The last shape is never remembered as refused, so one is always left.
    let mut shapes = all;
    shapes.retain(|shape| !known.shapes.contains(shape));
    let mut refusal = known.fields;
    let forget = || {
        refused().remove(&key);
        let mut note = exchange.note_mut();
        note.fields_refused = None;
        note.reason = None;
    };

    let mut index = 0;
    loop {
        let shape @ (with_thinking, with_fields) = shapes[index];
        if !with_fields {
            if let Some((status, reason)) = &refusal {
                let mut note = exchange.note_mut();
                note.fields_refused = Some(*status);
                note.reason = reason.clone();
            }
        }
        let mut request = body.clone();
        if with_thinking {
            request.extend(thinking.clone());
        }
        if with_fields {
            request.extend(fields.clone());
        }
        let response = client.post(url).json(&request).send().await?;
        let status = response.status();
        debug!("Chat completion response received with status {status}");
        let retry = matches!(status.as_u16(), 400 | 422) && index + 1 < shapes.len();
        if !retry {
            if matches!(status.as_u16(), 400 | 401 | 403 | 404 | 422) {
                forget();
            }
            return Ok(Sent {
                response,
                with_fields,
                thinking_refused: !with_thinking && !with_fields && !thinking.is_empty(),
            });
        }
        let text = response.text().await.unwrap_or_default();
        // Codes only: the reason may name the user's fields.
        info!(
            "Endpoint rejected the request (status {status}, {:?}); trying with less",
            crate::llm_client::error_codes(&text)
        );
        if with_fields {
            refusal = Some((status.as_u16(), refusal_reason(&text, Some(&fields))));
        }
        let mut all_refused = refused();
        let entry = all_refused.entry(key.clone()).or_default();
        entry.shapes.insert(shape);
        entry.fields = refusal.clone();
        drop(all_refused);
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atype::config::AtypeConfig;
    use serde_json::json;

    fn fields(value: Value) -> Fields {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn a_json_object_is_used_and_nothing_adds_nothing() {
        assert_eq!(
            parse(r#" {"temperature": 0, "a": {"b": [1]}} "#),
            Ok(Some(fields(json!({"temperature": 0, "a": {"b": [1]}}))))
        );
        for empty in ["", "  \n ", "{}", " { } "] {
            assert_eq!(parse(empty), Ok(None), "{empty:?}");
        }
    }

    #[test]
    fn a_mistake_is_placed_and_named() {
        use Hint::*;
        for (text, line, hint) in [
            (r#"{"a": 1,}"#, 1, TrailingComma),
            ("{\"a\": [1,\n]}", 2, TrailingComma),
            (r#"{"a": 1"#, 1, Unfinished),
            (r#"{"a": "b"#, 1, Unfinished),
            (r#"{a: 1}"#, 1, NameQuotes),
            (r#"{'a': 1}"#, 1, NameQuotes),
            (r#"{"a" 1}"#, 1, Colon),
            (r#"{"a": 1 "b": 2}"#, 1, Comma),
            (r#"{"a": yes}"#, 1, Value),
            ("{“a”: 1}", 1, Punctuation),
            ("{\"a\"：1}", 1, Punctuation),
            ("{\"a\": 1，\"b\": 2}", 1, Punctuation),
            ("{\n  \"a\": 1,\n  b: 2\n}", 3, NameQuotes),
            (r#"{"a": 1} {"b": 2}"#, 1, Other),
        ] {
            match parse(text) {
                Err(Problem::Syntax {
                    line: at,
                    column,
                    hint: why,
                }) => {
                    assert_eq!((at, why), (line, hint), "{text:?}");
                    assert!(column >= 1, "{text:?}");
                }
                other => panic!("{text:?}: {other:?}"),
            }
        }
        // Quoted full-width punctuation is ordinary text.
        assert!(parse("{\"a\": \"好，“嗯”\"}").unwrap().is_some());
    }

    #[test]
    fn only_an_object_is_taken() {
        for text in ["[1]", "\"x\"", "3", "true", "null"] {
            assert_eq!(parse(text), Err(Problem::NotObject), "{text}");
        }
    }

    #[test]
    fn what_atype_sets_cannot_be_replaced_or_removed() {
        for name in [
            "model", "models", "messages", "prompt", "stream", "Model", "STREAM",
        ] {
            for value in ["1", "null"] {
                let text = format!(r#"{{"temperature": 1, "{name}": {value}}}"#);
                assert_eq!(
                    parse(&text),
                    Err(Problem::Protected {
                        name: name.to_string()
                    }),
                    "{text}"
                );
            }
        }
        // Deeper down the names mean something else.
        assert!(parse(r#"{"metadata": {"model": "x", "stream": 1}}"#)
            .unwrap()
            .is_some());
    }

    #[test]
    fn a_look_alike_name_is_refused() {
        for name in ["ſtream", "modeＬ", "a b", ""] {
            let text = json!({ name: true }).to_string();
            assert_eq!(
                parse(&text),
                Err(Problem::BadName {
                    name: name.to_string()
                }),
                "{name:?}"
            );
        }
    }

    #[test]
    fn the_size_is_limited() {
        let text = |n: usize| format!(r#"{{"a":"{}"}}"#, "x".repeat(n - 8));
        assert_eq!(text(MAX_CHARS).chars().count(), MAX_CHARS);
        assert!(parse(&text(MAX_CHARS)).unwrap().is_some());
        assert_eq!(
            parse(&text(MAX_CHARS + 1)),
            Err(Problem::TooLong {
                max: MAX_CHARS as u32
            })
        );
    }

    #[test]
    fn a_key_is_noticed() {
        for text in [
            r#"{"a": "sk-abcdefgh12345678"}"#,
            r#"{"a": "gsk_abcdefgh12345678"}"#,
            r#"{"a": "AIzaSyAbcdefgh12345678"}"#,
            r#"{"Authorization": "x"}"#,
            r#"{"h": {"x-api-key": "x"}}"#,
            r#"{"a": "Bearer abc"#,
            r#"{"api_key": "#,
        ] {
            assert!(looks_like_key(text), "{text}");
        }
        for text in [
            "",
            r#"{"max_tokens": 4096, "max_completion_tokens": 4096}"#,
            r#"{"user": "task-runner", "a": "disk-cache"}"#,
            r#"{"thinking": {"budget_tokens": 1024}}"#,
        ] {
            assert!(!looks_like_key(text), "{text}");
        }
    }

    #[test]
    fn text_is_kept_per_provider_and_only_usable_text_is_sent() {
        let mut saved = FieldsByProvider::default();
        assert_eq!(saved.get("gemini"), SavedFields::default());
        assert!(saved.save("gemini", r#"{"a": 1}"#));
        assert!(saved.save("groq", r#"{"b": 2}"#));
        assert_eq!(saved.used("gemini"), Some(fields(json!({"a": 1}))));
        assert_eq!(saved.used("groq"), Some(fields(json!({"b": 2}))));
        assert_eq!(saved.used("anthropic"), None);

        // Half typed: kept, not sent.
        assert!(!saved.save("gemini", r#"{"a": 1, "#));
        assert_eq!(saved.get("gemini").text, r#"{"a": 1, "#);
        assert_eq!(saved.used("gemini"), Some(fields(json!({"a": 1}))));
        assert!(!saved.save("gemini", r#"{"model": "x"}"#));
        assert_eq!(saved.used("gemini"), Some(fields(json!({"a": 1}))));
        // Nothing usable before: nothing is sent.
        assert!(!saved.save("anthropic", "{"));
        assert_eq!(saved.used("anthropic"), None);

        // The same object again changes nothing; an empty field clears it.
        assert!(!saved.save("groq", r#"{"b": 2}"#));
        assert!(saved.save("groq", "  "));
        assert_eq!(saved.get("groq"), SavedFields::default());
        assert!(saved.save("gemini", "{}"));
        assert_eq!(saved.used("gemini"), None);
        assert_eq!(saved.get("gemini").text, "{}");
    }

    /// A hand-edited `used` is checked like typed text.
    #[test]
    fn what_is_sent_is_checked_again() {
        let saved: FieldsByProvider = serde_json::from_value(json!({
            "gemini": { "text": "", "used": r#"{"model": "other"}"# },
            "groq": { "text": "", "used": "{" },
        }))
        .unwrap();
        assert_eq!(saved.used("gemini"), None);
        assert_eq!(saved.used("groq"), None);
    }

    /// `atype.json` as 0.4.2 writes it.
    const CONFIG_0_4_2: &str = r#"{
        "zh_post_enabled": true,
        "llm_timeout_ms": 3000,
        "llm_on_main_hotkey": true,
        "brain_enabled": false,
        "brain_dir": null,
        "defaults_version": 3,
        "dictionary": [],
        "command_timeout_ms": 9000,
        "profile": "me",
        "shared_synced_at": null,
        "shared_command_prompt_id": null,
        "style_rotation": ["a"],
        "live_preview": false,
        "filler_removal": false,
        "short_skip_chars": 3,
        "app_style_memory": false,
        "app_styles": [],
        "llm_fallback": { "provider_id": "cliproxy", "model": "small" },
        "llm_fallback_api_keys": { "cliproxy": "k" },
        "llm_fallback_base_urls": { "cliproxy": "http://127.0.0.1:9/v1" },
        "llm_main_wait_secs": 8,
        "llm_timeout_stays_on_fallback": true
    }"#;

    #[test]
    fn settings_from_0_4_2_load_unchanged() {
        let cfg: AtypeConfig = serde_json::from_str(CONFIG_0_4_2).unwrap();
        assert!(cfg.llm_request_fields.is_empty());
        assert!(cfg.llm_fallback_request_fields.is_empty());
        let old: Value = serde_json::from_str(CONFIG_0_4_2).unwrap();
        let mut new = serde_json::to_value(&cfg).unwrap();
        let added = new.as_object_mut().unwrap();
        assert_eq!(added.remove("llm_request_fields"), Some(json!({})));
        assert_eq!(added.remove("llm_fallback_request_fields"), Some(json!({})));
        assert_eq!(new, old);
    }

    #[test]
    fn a_wrong_value_keeps_the_other_settings() {
        for written in [
            r#""sk-secret""#,
            "3",
            "null",
            "[1]",
            r#"{"gemini": "x"}"#,
            r#"{"gemini": {"text": 3}}"#,
        ] {
            let json = format!(r#"{{"live_preview": false, "llm_request_fields": {written}}}"#);
            let cfg: AtypeConfig = serde_json::from_str(&json).unwrap();
            assert!(cfg.llm_request_fields.is_empty(), "{written}");
            assert!(!cfg.live_preview, "{written}");
        }
    }

    #[test]
    fn debug_output_never_shows_the_content() {
        let mut cfg = AtypeConfig::default();
        cfg.llm_request_fields
            .save("gemini", r#"{"user": "PRIVATE"}"#);
        cfg.llm_fallback_request_fields
            .save("gemini", r#"{"user": "PRIVATE"}"#);
        assert!(!format!("{cfg:?}").contains("PRIVATE"));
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

    /// Id, address and model of a provider, and its examples.
    fn shown(id: &str, base_url: &str, model: &str) -> Vec<(ExampleId, Value)> {
        examples(&provider(id, base_url), model)
            .into_iter()
            .map(|e| {
                // Every example is text the field accepts.
                assert!(parse(&e.json).unwrap().is_some(), "{id} {:?}", e.id);
                (e.id, serde_json::from_str(&e.json).unwrap())
            })
            .collect()
    }

    #[test]
    fn examples_fit_the_protocol_of_the_address() {
        use ExampleId::*;
        let gemini = "https://generativelanguage.googleapis.com/v1beta/openai";
        let low = (LowThinking, json!({"reasoning_effort": "low"}));
        let none = (NoThinking, json!({"reasoning_effort": "none"}));
        let thinking = (NoThinking, json!({"thinking": {"type": "disabled"}}));
        let limit = |name: &str| (AnswerLimit, json!({ name: 4096 }));
        assert_eq!(
            shown("gemini", gemini, "gemini-3.1-flash-lite"),
            std::slice::from_ref(&low)
        );
        assert_eq!(
            shown("gemini", gemini, "gemini-2.5-flash"),
            [none.clone(), low.clone()]
        );
        for (id, url) in [
            ("anthropic", "https://api.anthropic.com/v1"),
            ("custom", "https://api.anthropic.com/v1"),
            ("custom", "https://api.deepseek.com"),
        ] {
            assert_eq!(
                shown(id, url, "m"),
                [thinking.clone(), limit("max_tokens")],
                "{id} {url}"
            );
        }
        let router = |effort: &str| json!({"reasoning": {"effort": effort, "exclude": true}});
        assert_eq!(
            shown("custom", "https://openrouter.ai/api/v1", "m"),
            [
                (NoThinking, router("none")),
                (LowThinking, router("low")),
                limit("max_tokens")
            ]
        );
        for (id, url) in [
            ("groq", "https://api.groq.com/openai/v1"),
            ("cliproxy", "http://127.0.0.1:8317/v1"),
            ("custom", "https://api.openai.com/v1"),
        ] {
            assert_eq!(
                shown(id, url, "m"),
                [none.clone(), low.clone(), limit("max_completion_tokens")],
                "{id} {url}"
            );
        }
        assert_eq!(
            shown("custom", "http://localhost:11434/v1", "m"),
            [
                none,
                (
                    NoThinkingVllm,
                    json!({"chat_template_kwargs": {"enable_thinking": false}})
                ),
                limit("max_tokens")
            ]
        );
        assert!(shown("apple_intelligence", "apple-intelligence://local", "m").is_empty());
    }

    #[test]
    fn saying_how_to_think_takes_over_from_atype() {
        for value in [
            json!({"reasoning_effort": "high"}),
            json!({"Reasoning": {"max_tokens": 9}}),
            json!({"thinking": {"type": "enabled"}}),
            json!({"enable_thinking": false}),
            json!({"think": false}),
            json!({"chat_template_kwargs": {"enable_thinking": true}}),
            json!({"extra_body": {"google": {"thinking_config": {"thinking_budget": 0}}}}),
        ] {
            assert!(takes_over_thinking(&fields(value.clone())), "{value}");
        }
        for value in [
            json!({"temperature": 0}),
            json!({"max_tokens": 1}),
            json!({"extra_body": {"google": {"cached_content": "x"}}}),
        ] {
            assert!(!takes_over_thinking(&fields(value.clone())), "{value}");
        }
    }

    #[test]
    fn a_reason_names_codes_and_own_fields_only() {
        let own = fields(json!({"temprature": 1, "n": 2, "a": {"budget_tokens": 1}}));
        let reason = |body: &str| refusal_reason(body, Some(&own));
        assert_eq!(
            reason(
                r#"{"error":{"message":"Unknown: temprature near PRIVATE words","type":"invalid_request_error","code":400}}"#
            )
            .as_deref(),
            Some("invalid_request_error · \"temprature\"")
        );
        // Gemini answers with an array.
        assert_eq!(
            reason(
                r#"[{"error":{"code":400,"message":"Invalid value at 'budget_tokens'","status":"INVALID_ARGUMENT"}}]"#
            )
            .as_deref(),
            Some("INVALID_ARGUMENT · \"budget_tokens\"")
        );
        assert_eq!(
            reason(r#"{"error":{"param":"temprature","message":"PRIVATE"}}"#).as_deref(),
            Some("\"temprature\"")
        );
        assert_eq!(
            reason("plain text about temprature, PRIVATE").as_deref(),
            Some("\"temprature\"")
        );
        // Not a whole word, too short to tell, and nothing of the user's.
        for body in [
            r#"{"error":{"message":"temprature_x is unknown"}}"#,
            r#"{"error":{"message":"n is out of range"}}"#,
            r#"{"error":{"message":"PRIVATE"}}"#,
        ] {
            assert_eq!(reason(body), None, "{body}");
        }
        assert_eq!(
            refusal_reason(
                r#"{"error":{"type":"upstream_error","message":"temprature"}}"#,
                None
            )
            .as_deref(),
            Some("upstream_error")
        );
        // A name that is really a key is not kept.
        let leaked = fields(json!({"sk-abcdefgh12345678": 1}));
        assert_eq!(
            refusal_reason("unknown sk-abcdefgh12345678", Some(&leaked)),
            None
        );
    }
}
