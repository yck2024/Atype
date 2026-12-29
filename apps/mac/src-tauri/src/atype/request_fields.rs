//! The user's own request parameters for the LLM step: a small JSON object per
//! provider, one set for the main model and one for the fallback, added to the
//! request as written. See `docs/adr/0006-own-request-parameters.md`.

use crate::settings::PostProcessProvider;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use specta::Type;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// Where the mistake is. serde counts bytes; the user counts characters.
fn syntax_problem(text: &str, error: &serde_json::Error) -> Problem {
    let line = text.lines().nth(error.line().saturating_sub(1));
    let column = line.map_or(1, |line| {
        line.char_indices()
            .take_while(|(at, _)| *at < error.column())
            .count()
    });
    Problem::Syntax {
        line: error.line() as u32,
        column: column.max(1) as u32,
    }
}

/// The text typed for each provider, usable or not, by provider id. `Debug`
/// never shows the content.
#[derive(Clone, Default, Serialize, PartialEq, Eq, Type)]
pub struct FieldsByProvider(BTreeMap<String, String>);

impl FieldsByProvider {
    pub fn get(&self, provider: &str) -> String {
        self.0.get(provider).cloned().unwrap_or_default()
    }

    /// Keep `text` for `provider`; true when what is sent changed.
    pub fn save(&mut self, provider: &str, text: &str) -> bool {
        let before = self.used(provider);
        if text.trim().is_empty() {
            self.0.remove(provider);
        } else {
            self.0.insert(provider.to_string(), text.to_string());
        }
        before != self.used(provider)
    }

    /// What is sent for `provider`: nothing unless its text is usable.
    pub fn used(&self, provider: &str) -> Option<Fields> {
        parse(self.0.get(provider)?).ok().flatten()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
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

/// What one attempt adds to Atype's request, and whether its answer was cut
/// off at the length limit.
pub struct Exchange {
    fields: Option<Fields>,
    cut_off: AtomicBool,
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
            cut_off: AtomicBool::new(false),
        }
    }

    pub fn fields(&self) -> Option<&Fields> {
        self.fields.as_ref()
    }

    pub fn cut_off(&self) -> bool {
        self.cut_off.load(Ordering::Relaxed)
    }

    pub fn set_cut_off(&self, cut_off: bool) {
        self.cut_off.store(cut_off, Ordering::Relaxed);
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
    fn a_mistake_is_placed() {
        for (text, line) in [
            (r#"{"a": 1,}"#, 1),
            ("{\"a\": [1,\n]}", 2),
            (r#"{"a": 1"#, 1),
            (r#"{a: 1}"#, 1),
            ("{“a”: 1}", 1),
            ("{\n  \"a\": 1,\n  b: 2\n}", 3),
            (r#"{"a": 1} {"b": 2}"#, 1),
        ] {
            match parse(text) {
                Err(Problem::Syntax { line: at, column }) => {
                    assert_eq!(at, line, "{text:?}");
                    assert!(column >= 1, "{text:?}");
                }
                other => panic!("{text:?}: {other:?}"),
            }
        }
        // Characters are counted, not bytes.
        assert_eq!(
            parse(r#"{"好": x}"#),
            Err(Problem::Syntax { line: 1, column: 7 })
        );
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
    fn text_is_kept_per_provider_and_only_usable_text_is_sent() {
        let mut saved = FieldsByProvider::default();
        assert_eq!(saved.get("gemini"), "");
        assert!(saved.save("gemini", r#"{"a": 1}"#));
        assert!(saved.save("groq", r#"{"b": 2}"#));
        assert_eq!(saved.used("gemini"), Some(fields(json!({"a": 1}))));
        assert_eq!(saved.used("groq"), Some(fields(json!({"b": 2}))));
        assert_eq!(saved.used("anthropic"), None);

        // Half typed or against the rules: kept, nothing sent.
        for text in [r#"{"a": 1, "#, r#"{"model": "x"}"#] {
            saved.save("gemini", text);
            assert_eq!(saved.get("gemini"), text);
            assert_eq!(saved.used("gemini"), None, "{text}");
        }

        // The same object again changes nothing; an empty field clears it.
        assert!(!saved.save("groq", r#"{"b": 2}"#));
        assert!(saved.save("groq", "  "));
        assert_eq!(saved.get("groq"), "");
        assert!(!saved.save("gemini", "{}"));
        assert_eq!(saved.used("gemini"), None);
        assert_eq!(saved.get("gemini"), "{}");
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
            r#"{"gemini": 3}"#,
            r#"{"gemini": {"text": "x"}}"#,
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
}
