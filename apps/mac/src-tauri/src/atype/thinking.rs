//! How much the LLM model thinks before it answers: the 思考 choice in 後處理.
//! It is saved per role (main, fallback) and per provider, and an endpoint
//! only offers the levels it takes. The request field of each level is in
//! `llm_client::reasoning_params`. See `docs/adr/0005-llm-thinking.md`.

use super::attempts::Role;
use super::config::AtypeConfig;
use crate::settings::{AppSettings, PostProcessProvider, APPLE_INTELLIGENCE_PROVIDER_ID};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use specta::Type;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum Thinking {
    /// Send no field: the model or the proxy decides.
    #[default]
    Default,
    Off,
    Low,
    Medium,
    High,
}

/// The chosen levels in `atype.json`, by provider id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct ThinkingChoices {
    pub main: HashMap<String, Thinking>,
    pub fallback: HashMap<String, Thinking>,
}

impl ThinkingChoices {
    fn side(&mut self, role: Role) -> &mut HashMap<String, Thinking> {
        match role {
            Role::Main => &mut self.main,
            Role::Fallback => &mut self.fallback,
        }
    }

    pub fn saved(&self, role: Role, provider_id: &str) -> Option<Thinking> {
        match role {
            Role::Main => &self.main,
            Role::Fallback => &self.fallback,
        }
        .get(provider_id)
        .copied()
    }

    pub fn save(&mut self, role: Role, provider_id: String, level: Thinking) {
        self.side(role).insert(provider_id, level);
    }
}

/// Read `llm_thinking`: whatever cannot be read counts as not chosen, so a
/// wrong value does not reset the rest of `atype.json`.
pub fn readable_choices<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ThinkingChoices, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let side = |role: &str| {
        value
            .get(role)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(id, level)| Some((id.clone(), Thinking::deserialize(level).ok()?)))
            .collect()
    };
    Ok(ThinkingChoices {
        main: side("main"),
        fallback: side("fallback"),
    })
}

/// The levels `provider` can be asked for; none when it has no control.
pub fn offered(provider: &PostProcessProvider) -> &'static [Thinking] {
    use Thinking::*;
    if provider.id == APPLE_INTELLIGENCE_PROVIDER_ID {
        &[]
    } else if crate::llm_client::is_deepseek(provider) {
        // DeepSeek has no medium of its own: it runs it as high.
        &[Default, Off, Low, High]
    } else if provider.id == "anthropic" {
        // Its OpenAI-compatible endpoint ignores effort levels.
        &[Default, Off]
    } else {
        &[Default, Off, Low, Medium, High]
    }
}

/// What a call to `provider` asks for: the saved level when the endpoint takes
/// it, else what Atype did before there was a choice (Custom and OpenRouter:
/// off; the others: nothing).
pub fn effective(provider: &PostProcessProvider, saved: Option<Thinking>) -> Thinking {
    saved
        .filter(|level| offered(provider).contains(level))
        .unwrap_or(match provider.id.as_str() {
            "custom" | "openrouter" => Thinking::Off,
            _ => Thinking::Default,
        })
}

/// What the 思考 control of one model shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct LlmThinking {
    pub provider_id: String,
    pub level: Thinking,
    pub levels: Vec<Thinking>,
    /// The endpoint refused this level for this model since the app started.
    pub refused: bool,
}

/// The control for the model of `role`; `None` when it has none (no usable
/// fallback, Apple Intelligence).
pub fn view(settings: &AppSettings, cfg: &AtypeConfig, role: Role) -> Option<LlmThinking> {
    let settings = match role {
        Role::Main => settings.clone(),
        Role::Fallback => {
            let mut selected = cfg.llm_fallback.as_ref()?.select(settings)?;
            let id = selected.post_process_provider_id.clone();
            super::fallback::use_own_endpoint(&mut selected, cfg, &id);
            selected
        }
    };
    let provider = settings.active_post_process_provider()?;
    let levels = offered(provider);
    if levels.is_empty() {
        return None;
    }
    let model = settings.post_process_models.get(&provider.id);
    let level = effective(provider, cfg.llm_thinking.saved(role, &provider.id));
    Some(LlmThinking {
        provider_id: provider.id.clone(),
        level,
        levels: levels.to_vec(),
        refused: crate::llm_client::thinking_refused(
            provider,
            model.map(String::as_str).unwrap_or_default(),
            level,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::Thinking::*;
    use super::*;
    use crate::atype::fallback::LlmFallback;

    const ALL: &[Thinking] = &[Default, Off, Low, Medium, High];

    fn provider(id: &str) -> PostProcessProvider {
        let mut provider = AppSettings::default()
            .post_process_provider("custom")
            .unwrap()
            .clone();
        provider.id = id.to_string();
        provider
    }

    #[test]
    fn without_a_choice_only_custom_and_openrouter_turn_thinking_off() {
        for (id, expected) in [
            ("custom", Off),
            ("openrouter", Off),
            ("cliproxy", Default),
            ("gemini", Default),
            ("anthropic", Default),
            ("groq", Default),
            ("openai", Default),
        ] {
            assert_eq!(effective(&provider(id), None), expected, "{id}");
        }
    }

    #[test]
    fn each_endpoint_offers_only_what_it_takes() {
        for id in ["custom", "openrouter", "cliproxy", "gemini", "groq"] {
            assert_eq!(offered(&provider(id)), ALL, "{id}");
        }
        assert_eq!(offered(&provider("anthropic")), [Default, Off]);
        assert!(offered(&provider(APPLE_INTELLIGENCE_PROVIDER_ID)).is_empty());
        let mut deepseek = provider("custom");
        deepseek.base_url = "https://api.deepseek.com".to_string();
        assert_eq!(offered(&deepseek), [Default, Off, Low, High]);
    }

    #[test]
    fn a_level_the_endpoint_does_not_take_counts_as_not_chosen() {
        assert_eq!(effective(&provider("anthropic"), Some(High)), Default);
        assert_eq!(effective(&provider("anthropic"), Some(Off)), Off);
        assert_eq!(effective(&provider("custom"), Some(Default)), Default);
        assert_eq!(effective(&provider("gemini"), Some(Low)), Low);
    }

    #[test]
    fn an_old_or_unreadable_file_keeps_the_other_settings() {
        let read = |json: &str| serde_json::from_str::<AtypeConfig>(json).unwrap();
        let old = read(r#"{"live_preview": false, "llm_main_wait_secs": 8}"#);
        assert_eq!(old.llm_thinking, ThinkingChoices::default());
        assert!(!old.live_preview);

        for wrong in [
            "null",
            "3",
            r#""off""#,
            "[1]",
            r#"{"main": "off", "fallback": null}"#,
            r#"{"main": {"gemini": "extreme", "groq": 2}}"#,
        ] {
            let cfg = read(&format!(
                r#"{{"live_preview": false, "llm_thinking": {wrong}}}"#
            ));
            assert_eq!(cfg.llm_thinking, ThinkingChoices::default(), "{wrong}");
            assert!(!cfg.live_preview, "{wrong}");
        }

        let cfg = read(r#"{"llm_thinking": {"main": {"gemini": "low", "groq": "huge"}}}"#);
        assert_eq!(cfg.llm_thinking.saved(Role::Main, "gemini"), Some(Low));
        assert_eq!(cfg.llm_thinking.saved(Role::Main, "groq"), None);
    }

    #[test]
    fn choices_are_kept_per_role_and_provider() {
        let mut cfg = AtypeConfig::default();
        cfg.llm_thinking
            .save(Role::Main, "cliproxy".to_string(), High);
        cfg.llm_thinking
            .save(Role::Fallback, "cliproxy".to_string(), Off);
        assert_eq!(cfg.llm_thinking.saved(Role::Main, "cliproxy"), Some(High));
        assert_eq!(
            cfg.llm_thinking.saved(Role::Fallback, "cliproxy"),
            Some(Off)
        );
        assert_eq!(cfg.llm_thinking.saved(Role::Main, "gemini"), None);
        let saved = serde_json::to_string(&cfg).unwrap();
        assert!(saved.contains(r#""cliproxy":"high""#), "{saved}");
        assert_eq!(serde_json::from_str::<AtypeConfig>(&saved).unwrap(), cfg);
    }

    #[test]
    fn the_control_follows_the_model_of_its_role() {
        let mut settings = AppSettings {
            post_process_provider_id: "anthropic".to_string(),
            ..AppSettings::default()
        };
        let mut cfg = AtypeConfig::default();
        assert_eq!(view(&settings, &cfg, Role::Fallback), None);
        let main = view(&settings, &cfg, Role::Main).unwrap();
        assert_eq!((main.level, main.levels), (Default, vec![Default, Off]));

        cfg.llm_fallback = Some(LlmFallback {
            provider_id: "custom".to_string(),
            model: "small".to_string(),
        });
        let fallback = view(&settings, &cfg, Role::Fallback).unwrap();
        assert_eq!(fallback.provider_id, "custom");
        assert_eq!((fallback.level, fallback.refused), (Off, false));
        // The fallback's own address decides what its endpoint takes.
        cfg.llm_fallback_base_urls
            .insert("custom".to_string(), "https://api.deepseek.com".to_string());
        let fallback = view(&settings, &cfg, Role::Fallback).unwrap();
        assert_eq!(fallback.levels, [Default, Off, Low, High]);

        settings.post_process_provider_id = APPLE_INTELLIGENCE_PROVIDER_ID.to_string();
        assert_eq!(view(&settings, &cfg, Role::Main), None);
    }
}
