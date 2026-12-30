//! Atype-specific policy kept in one file so upstream (Handy) merges stay small.
//!
//! Everything here is a filter or default on top of Handy's own machinery.
//! Hooks into Handy code (each a one-line call):
//! - `ModelManager::get_available_models` → [`shape_model_list`]
//! - `actions::process_transcription_output` → [`zh_post::polish`] and the
//!   LLM time budget from [`config::AtypeConfig::llm_timeout_ms`]
//! - `lib.rs` setup → [`init`] (second-brain listener, launch and daily
//!   update checks in [`update`])
//! - Tray 「檢查更新...」 and `trigger_update_check` → [`update::check_now`]
//! - `lib.rs` `collect_commands!` → [`commands`] (the 個人化 settings page)
//! - `actions::process_transcription_output` → [`add_japanese_guard`] (Japanese
//!   stays Japanese: [`japanese`] replaces the Chinese layer for Japanese)
//! - `--polish TEXT` on the CLI → [`zh_post::polish`]
//! - Keyboard backends → [`hotkey`] (macOS F1/F2 compatibility)
//! - Shift+F2 AI style rotation → [`style`]
//! - `actions::TranscribeAction::start` → [`live_preview_enabled`] (words on
//!   the Live card while recording, see [`live_preview`])
//! - `managers::transcription::run_engine` → [`long_audio::transcribe`]
//!   (SenseVoice gets a long recording in pieces)
//! - `actions::TranscribeAction::stop` → [`end_recording`] (fixes the
//!   session's AI style, see [`SessionStyle`])
//! - `actions::process_transcription_output` → [`local_text`] (dictionary and
//!   spoken fillers), [`skip_llm_for_short`] (a short F2 sentence pastes the
//!   local result) and [`add_translate_target`] (translation direction)
//! - Dictation output in `actions::TranscribeAction::stop` and tray copy →
//!   [`zh_post::join_japanese`]
//! - Model loading and the first press without a model → [`model_gate`]
//! - `actions::process_transcription_output` → [`fallback::rewrite`] (a second
//!   model when the selected one fails)
//! - Paste in `actions::TranscribeAction::stop` → [`fallback::finish_overlay`]
//!   (the notice that the fallback took over)
//! - `overlay.rs` window sizes → [`fallback::mark_height`]
//! - `lib.rs` `run` → [`log_panics`] (a panic reaches the log file)

pub mod app_style;
pub mod attempts;
pub mod brain;
pub mod commands;
pub mod config;
pub mod defaults;
pub mod dictionary;
pub mod fallback;
pub mod hotkey;
pub mod japanese;
pub mod live_preview;
pub mod long_audio;
pub mod model_gate;
pub mod prompts;
pub mod request_fields;
pub mod shared;
pub mod style;
pub mod update;
pub mod zh_post;

use crate::managers::model::ModelInfo;
use tauri::AppHandle;

/// Whether the plain "transcribe" hotkey should also run LLM post-processing.
pub fn main_hotkey_polishes(app: &AppHandle) -> bool {
    crate::settings::get_settings(app).post_process_enabled && config::load(app).llm_on_main_hotkey
}

/// Whether the live preview is turned on in `atype.json`.
pub fn live_preview_enabled(app: &AppHandle) -> bool {
    config::update(app, |cfg| cfg.live_preview)
        .inspect_err(|e| log::warn!("{e}"))
        .unwrap_or(false)
}

/// The local steps every transcription gets before the LLM: the personal
/// dictionary, then (when on) spoken fillers and stutters, skipped for
/// Japanese like the Chinese layer (`selected_language` is the language
/// setting). Without an LLM result, this is the input to final formatting.
pub fn local_text(
    transcription: &str,
    cfg: &config::AtypeConfig,
    selected_language: &str,
) -> String {
    let text = dictionary::apply(transcription, &cfg.dictionary);
    if cfg.filler_removal {
        zh_post::strip_fillers_for(&text, selected_language)
    } else {
        text
    }
}

/// Words that make 萬用口令 do more than clean up (寫成信, 翻英文, 條列…).
/// A short sentence with one of them still goes to the LLM.
const SMART_FORMAT_WORDS: &[&str] = &[
    "信",
    "郵件",
    "邮件",
    "email",
    "訊息",
    "讯息",
    "回覆",
    "回复",
    "回他",
    "回她",
    "幫我回",
    "帮我回",
    "條列",
    "条列",
    "重點",
    "重点",
    "會議",
    "会议",
    "待辦",
    "待办",
    "todo",
    "公告",
    "通知",
    "正式",
    "書面",
    "书面",
    "翻",
    "英文",
    "中文",
];

/// Characters that count toward the short-sentence limit: letters (Chinese
/// included) and digits, not spaces or punctuation.
fn visible_chars(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

/// Whether a command (F2) call with style `style` may skip the LLM because
/// `text` is at most `max_chars` long. Only plain cleanup styles qualify:
/// 整理口語, and 萬用口令 when the sentence names no format. Any style that
/// transforms the text (translate, letter, bullets, custom…) always gets the
/// LLM, however short the sentence. `max_chars` 0 turns this off.
pub fn short_enough_to_skip(style: Option<&str>, text: &str, max_chars: u32) -> bool {
    let n = visible_chars(text);
    if max_chars == 0 || n == 0 || n > max_chars as usize {
        return false;
    }
    match style {
        Some(prompts::CLEANUP_ID) => true,
        Some(prompts::SMART_ID) => {
            let lower = text.to_lowercase();
            !SMART_FORMAT_WORDS.iter().any(|w| lower.contains(w))
        }
        _ => false,
    }
}

/// [`short_enough_to_skip`] for this call (after [`prompt_for_call`] picked
/// the style). The main hotkey (F1) is never affected.
pub fn skip_llm_for_short(
    settings: &crate::settings::AppSettings,
    cfg: &config::AtypeConfig,
    command: bool,
    text: &str,
) -> bool {
    let skip = command
        && short_enough_to_skip(
            settings.post_process_selected_prompt_id.as_deref(),
            text,
            cfg.short_skip_chars,
        );
    if skip {
        log::info!("Atype: short sentence; pasting the local result without the LLM");
    }
    skip
}

/// Which way the translate style goes for `text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslateTarget {
    English,
    Chinese,
}

impl TranslateTarget {
    /// Mostly Chinese → English; mostly English → Chinese. Chinese
    /// characters are weighed against English words one for one, so Chinese
    /// with a few English terms (「這個 API 的 latency 太高」) counts as Chinese
    /// and English with a Chinese name (「Let's meet at 路易莎」) as English.
    pub fn for_text(text: &str) -> Self {
        let han = text.chars().filter(|c| zh_post::is_cjk(*c)).count();
        let words = text
            .split(|c: char| !c.is_ascii_alphabetic())
            .filter(|w| !w.is_empty())
            .count();
        if han > 0 && han >= words {
            Self::English
        } else if words > 0 {
            Self::Chinese
        } else {
            Self::English
        }
    }

    fn block(self) -> &'static str {
        match self {
            Self::English => "\n<target_language>英文</target_language>\n",
            Self::Chinese => "\n<target_language>台灣正體中文</target_language>\n",
        }
    }
}

/// For the translate style, tell the LLM which way to translate this text
/// (see [`TranslateTarget::for_text`]), on this (per-call) copy of the
/// settings. Other styles are left alone.
pub fn add_translate_target(settings: &mut crate::settings::AppSettings, text: &str) {
    if settings.post_process_selected_prompt_id.as_deref() != Some(prompts::TRANSLATE_ID) {
        return;
    }
    append_to_selected_prompt(settings, TranslateTarget::for_text(text).block());
}

/// Name fragments of models that cannot clean up text over a plain chat
/// completion: realtime/WebSocket-only (`live`), speech, image, video, music,
/// embeddings and agent previews. Matched against the lowercased model id.
const NON_CHAT_MODEL_MARKERS: &[&str] = &[
    "live",
    "realtime",
    "streaming",
    "native-audio",
    "tts",
    "transcribe",
    "whisper",
    "image",
    "imagen",
    "nano-banana",
    "veo",
    "lyria",
    "embedding",
    "aqa",
    "robotics",
    "computer-use",
    "deep-research",
    "antigravity",
    "moderation",
    "dall-e",
];

/// Drop models the post-processing call cannot use from a provider's model
/// list, so they never show up in the model picker.
pub fn chat_models_only(models: Vec<String>) -> Vec<String> {
    models.into_iter().filter(|m| is_chat_model(m)).collect()
}

pub fn is_chat_model(model: &str) -> bool {
    let id = model.to_lowercase();
    !NON_CHAT_MODEL_MARKERS
        .iter()
        .any(|marker| id.contains(marker))
}

/// Pick the prompt and time budget for this call, on a (per-call) copy of
/// the settings. The command hotkey uses the prompt selected in 後處理
/// (default 萬用口令) with the longer command budget; the main hotkey, when
/// it runs the LLM at all, always uses the plain cleanup prompt.
pub fn prompt_for_call(
    settings: &mut crate::settings::AppSettings,
    cfg: &config::AtypeConfig,
    command: bool,
) -> u64 {
    if command {
        use_session_prompt(settings, session_prompt().as_deref());
        return cfg.command_timeout_ms.max(cfg.llm_timeout_ms);
    }
    if settings
        .post_process_prompts
        .iter()
        .any(|p| p.id == prompts::CLEANUP_ID)
    {
        settings.post_process_selected_prompt_id = Some(prompts::CLEANUP_ID.to_string());
    }
    cfg.llm_timeout_ms
}

/// Use the session's style (see [`SessionStyle`]), if that prompt still
/// exists, so a style change from the settings page or an iPhone sync while
/// the session records or processes does not change its output.
fn use_session_prompt(settings: &mut crate::settings::AppSettings, session: Option<&str>) {
    if let Some(id) = session.filter(|id| settings.post_process_prompts.iter().any(|p| p.id == *id))
    {
        settings.post_process_selected_prompt_id = Some(id.to_string());
    }
}

/// The AI style of the running session. It is taken when the recording
/// starts; while an F2 (AI command) session records, Shift+F2 may still move
/// it ([`style::cycle`]). It is fixed when the recording ends, so the rewrite
/// uses the style that was showing at that moment.
#[derive(Debug, Default)]
pub(crate) struct SessionStyle {
    prompt: Option<String>,
    /// Whether Shift+F2 may still change `prompt`: an F2 session that is
    /// still recording.
    open: bool,
    /// Bundle id of the app in front when the session started (where the
    /// text gets pasted), for [`app_style`].
    app: Option<String>,
}

impl SessionStyle {
    const fn new() -> Self {
        Self {
            prompt: None,
            open: false,
            app: None,
        }
    }

    fn begin(&mut self, prompt: Option<String>, command: bool, app: Option<String>) {
        self.prompt = prompt;
        self.open = command;
        self.app = app;
    }

    /// An F1 session upgraded to a command session while recording.
    fn open_for_command(&mut self) {
        self.open = true;
    }

    /// The session's style id.
    pub(crate) fn prompt(&self) -> Option<&str> {
        self.prompt.as_deref()
    }

    /// Move the session to `id`. Refused (false) unless an F2 session is
    /// still recording.
    pub(crate) fn step(&mut self, id: &str) -> bool {
        if self.open {
            self.prompt = Some(id.to_string());
        }
        self.open
    }

    /// The recording ended: the style is fixed for the rest of the session.
    /// For an F2 session, returns the app it pastes into and its style, for
    /// that app to remember.
    fn close(&mut self) -> Option<(String, String)> {
        let was_command = std::mem::replace(&mut self.open, false);
        if !was_command {
            return None;
        }
        Some((self.app.clone()?, self.prompt.clone()?))
    }
}

static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();
static COMMAND_UPGRADE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SESSION: std::sync::Mutex<SessionStyle> = std::sync::Mutex::new(SessionStyle::new());

fn session() -> std::sync::MutexGuard<'static, SessionStyle> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner())
}

fn session_prompt() -> Option<String> {
    session().prompt.clone()
}

/// Run `f` on the session's style while an F2 session records; `None`
/// (without running `f`) otherwise. The lock is held throughout, so the
/// recording cannot end halfway through a Shift+F2 step.
pub(crate) fn with_recording_command_session<R>(
    f: impl FnOnce(&mut SessionStyle) -> R,
) -> Option<R> {
    let mut session = session();
    session.open.then(|| f(&mut session))
}

/// The recording of the current session ended (its key released in
/// hold-to-talk, or pressed again): its AI style no longer changes.
pub fn end_recording() {
    let used = session().close();
    if let (Some((app_id, style_id)), Some(app)) = (used, APP.get()) {
        app_style::remember_for_app(app, &app_id, &style_id);
    }
}

/// Start of a recording session: tell the overlay which mode and AI style it
/// is in, remember that style for the session (Shift+F2 may still move it
/// while an F2 session records), and forget any upgrade left from the
/// previous session.
pub fn begin_session(app: &AppHandle, command: bool) {
    COMMAND_UPGRADE.store(false, std::sync::atomic::Ordering::SeqCst);
    shared::sync(app);
    let front_app = app_style::front_app_id();
    if command {
        app_style::use_for_app(app, front_app.as_deref());
    }
    let style = style::current(app);
    session().begin(style.as_ref().map(|s| s.id.clone()), command, front_app);
    fallback::mark_session(app, command || main_hotkey_polishes(app));
    use tauri::Emitter;
    let _ = app.emit("atype-style", style);
    let _ = app.emit("atype-command-mode", command);
}

/// The command hotkey usually extends the main one (main = right ⌘ + right
/// ⌥, command = the same plus ←), so the main hotkey is already recording
/// when the command press arrives. Upgrade that session to a command session
/// instead of ignoring the press. Returns whether it upgraded.
pub fn upgrade_to_command(pressed: &str, recording: &str) -> bool {
    if pressed != "transcribe_with_post_process" || recording != "transcribe" {
        return false;
    }
    COMMAND_UPGRADE.store(true, std::sync::atomic::Ordering::SeqCst);
    session().open_for_command();
    if let Some(app) = APP.get() {
        use tauri::Emitter;
        fallback::mark_session(app, true);
        let _ = app.emit("atype-command-mode", true);
    }
    true
}

/// Whether the session that is ending was upgraded to a command session.
pub fn take_command_upgrade() -> bool {
    COMMAND_UPGRADE.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// Append the dictionary's `<known_terms>` block to the selected prompt in
/// this (per-call) copy of the settings. The stored prompt is not changed.
pub fn add_known_terms(
    settings: &mut crate::settings::AppSettings,
    dictionary: &[dictionary::DictEntry],
) {
    let Some(block) = dictionary::known_terms_prompt(dictionary) else {
        return;
    };
    append_to_selected_prompt(settings, &block);
}

/// Append the user's profile as <about_me> (signature, title, company…).
pub fn add_profile(settings: &mut crate::settings::AppSettings, profile: &str) {
    let p = profile.trim();
    if p.is_empty() {
        return;
    }
    let block = format!(
        "\n<about_me>\n{p}\n</about_me>\n以上是使用者本人的資料。只在輸出格式本來就需要署名、自稱、職稱、公司或聯絡方式時使用（例如信件、公告），不要再標【待補】；不要因為有這些資料就把內容改寫成信件或加上署名。\n"
    );
    append_to_selected_prompt(settings, &block);
}

/// When the dictation is Japanese (it has hiragana, or the language setting is
/// Japanese), tell the LLM to keep it
/// Japanese. The presets ask for Taiwan Traditional Chinese, which the model
/// otherwise applies to Japanese kanji (本当 → 本當). Chinese input gets no
/// extra text. The stored prompt is not changed.
pub fn add_japanese_guard(settings: &mut crate::settings::AppSettings, transcription: &str) {
    if !japanese::is_japanese(transcription, &settings.selected_language) {
        return;
    }
    append_to_selected_prompt(settings, japanese::PROMPT_GUARD);
}

fn append_to_selected_prompt(settings: &mut crate::settings::AppSettings, block: &str) {
    let Some(id) = settings.post_process_selected_prompt_id.clone() else {
        return;
    };
    if let Some(prompt) = settings
        .post_process_prompts
        .iter_mut()
        .find(|p| p.id == id)
    {
        prompt.prompt.push_str(block);
    }
}

/// Write every panic to the log file before the default hook runs. A release
/// build launched from Finder has no terminal, so without this a panic that
/// ends the app (one on the main thread aborts it) leaves no trace in
/// `handy.log`.
pub fn log_panics() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let backtrace = std::backtrace::Backtrace::force_capture();
        log::error!(
            "panic on thread '{}': {info}\n{backtrace}",
            thread.name().unwrap_or("unnamed")
        );
        default_hook(info);
    }));
}

/// Everything Atype wires up at runtime. Called once after Handy's managers
/// are registered.
pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
    defaults::apply_once(app);
    shared::sync(app);
    brain::init(app);
    update::init(app);
}

/// Models shown in the UI / CLI, in display order. The first entry is the
/// recommended one. Catalog entries are matched by repo id prefix because
/// Handy's registry id is `"{repo_id}/{filename}"` (one entry per quant file
/// that exists on disk, plus the default quant); these run through
/// transcribe-cpp (Metal on Apple Silicon). The last two are legacy ONNX/ggml
/// entries matched by exact id.
pub const MODELS: &[&str] = &[
    "handy-computer/SenseVoiceSmall-gguf", // zh/yue/en/ja/ko, non-autoregressive, fastest
    "handy-computer/Qwen3-ASR-0.6B-gguf",  // 30 languages, strong Chinese; A/B against SenseVoice
    "handy-computer/Fun-ASR-Nano-2512-gguf", // zh/en/ja, newer FunAudioLLM model
    "handy-computer/Breeze-ASR-25-gguf",   // MediaTek, Taiwan Mandarin + code-switching
    "handy-computer/Qwen3-ASR-1.7B-gguf",
    "handy-computer/Fun-ASR-MLT-Nano-2512-gguf",
    "handy-computer/whisper-large-v3-turbo-gguf", // reference only
    "handy-computer/moonshine-tiny-zh-gguf",
    "handy-computer/moonshine-base-zh-gguf",
    "sense-voice-int8", // legacy ONNX SenseVoice (CPU, transcribe-rs); used by the Linux smoke test
    "breeze-asr",       // legacy ggml Breeze
];

fn matches(entry: &str, id: &str) -> bool {
    id == entry
        || id
            .strip_prefix(entry)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub fn model_rank(id: &str) -> usize {
    MODELS
        .iter()
        .position(|m| matches(m, id))
        .unwrap_or(MODELS.len())
}

pub fn is_allowed_model(id: &str) -> bool {
    model_rank(id) < MODELS.len()
}

pub fn is_recommended_model(id: &str) -> bool {
    MODELS.first().is_some_and(|m| matches(m, id))
}

/// Filter, re-flag and re-order Handy's model list for Atype.
pub fn shape_model_list(list: &mut Vec<ModelInfo>) {
    list.retain(|m| is_allowed_model(&m.id) || m.is_downloaded);
    for m in list.iter_mut() {
        m.is_recommended = is_recommended_model(&m.id);
    }
    list.sort_by_key(|m| model_rank(&m.id));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_press_upgrades_a_main_session_once() {
        assert!(!upgrade_to_command(
            "transcribe",
            "transcribe_with_post_process"
        ));
        assert!(!upgrade_to_command("cancel", "transcribe"));
        assert!(upgrade_to_command(
            "transcribe_with_post_process",
            "transcribe"
        ));
        assert!(take_command_upgrade());
        assert!(!take_command_upgrade());
    }

    #[test]
    fn japanese_input_gets_the_guard_and_chinese_input_does_not() {
        let selected = |s: &crate::settings::AppSettings| {
            s.post_process_prompts
                .iter()
                .find(|p| Some(&p.id) == s.post_process_selected_prompt_id.as_ref())
                .unwrap()
                .prompt
                .clone()
        };
        let mut settings = crate::settings::get_default_settings();
        prompts::add_missing(&mut settings.post_process_prompts);
        settings.post_process_selected_prompt_id = Some(prompts::CLEANUP_ID.into());
        let base = selected(&settings);

        add_japanese_guard(&mut settings, "我們明天下午開會");
        add_japanese_guard(&mut settings, "本當");
        assert_eq!(selected(&settings), base, "Chinese prompt must not change");

        add_japanese_guard(&mut settings, "我喜欢吃ラーメン");
        assert_eq!(selected(&settings), base, "katakana alone is not Japanese");

        add_japanese_guard(&mut settings, "本当に会議があるの");
        let ja = selected(&settings);
        assert!(ja.starts_with(&base));
        assert!(ja.contains("<japanese_input>") && ja.contains("不要換成繁體中文字形"));

        let mut ja_setting = crate::settings::get_default_settings();
        prompts::add_missing(&mut ja_setting.post_process_prompts);
        ja_setting.post_process_selected_prompt_id = Some(prompts::CLEANUP_ID.into());
        ja_setting.selected_language = "ja".into();
        add_japanese_guard(&mut ja_setting, "本当");
        assert!(selected(&ja_setting).contains("<japanese_input>"));
    }

    #[test]
    fn a_session_keeps_the_style_it_started_with() {
        let mut settings = crate::settings::get_default_settings();
        prompts::add_missing(&mut settings.post_process_prompts);
        settings.post_process_selected_prompt_id = Some(prompts::SMART_ID.into());
        use_session_prompt(&mut settings, Some(prompts::EMAIL_ID));
        assert_eq!(
            settings.post_process_selected_prompt_id.as_deref(),
            Some(prompts::EMAIL_ID)
        );
        // A prompt deleted mid-session falls back to the current selection.
        use_session_prompt(&mut settings, Some("gone"));
        assert_eq!(
            settings.post_process_selected_prompt_id.as_deref(),
            Some(prompts::EMAIL_ID)
        );
        use_session_prompt(&mut settings, None);
        assert_eq!(
            settings.post_process_selected_prompt_id.as_deref(),
            Some(prompts::EMAIL_ID)
        );
    }

    /// The prompt the rewrite of `session` uses when this Mac's selection
    /// is `selected` (what `prompt_for_call` does for a command session).
    fn rewrite_prompt(session: &SessionStyle, selected: &str) -> String {
        let mut settings = crate::settings::get_default_settings();
        prompts::add_missing(&mut settings.post_process_prompts);
        settings.post_process_selected_prompt_id = Some(selected.into());
        use_session_prompt(&mut settings, session.prompt());
        settings.post_process_selected_prompt_id.unwrap()
    }

    #[test]
    fn a_style_changed_while_f2_records_is_used_for_the_rewrite() {
        let mut session = SessionStyle::new();
        session.begin(Some(prompts::SMART_ID.into()), true, None);
        assert!(session.step(prompts::EMAIL_ID));
        let _ = session.close();
        assert_eq!(
            rewrite_prompt(&session, prompts::SMART_ID),
            prompts::EMAIL_ID
        );
        // Several presses: the last style before the recording ended wins.
        session.begin(Some(prompts::SMART_ID.into()), true, None);
        assert!(session.step(prompts::EMAIL_ID));
        assert!(session.step("atype_chat_reply"));
        let _ = session.close();
        assert_eq!(
            rewrite_prompt(&session, prompts::EMAIL_ID),
            "atype_chat_reply"
        );
    }

    #[test]
    fn no_change_while_recording_keeps_the_starting_style() {
        let mut session = SessionStyle::new();
        session.begin(Some(prompts::EMAIL_ID.into()), true, None);
        let _ = session.close();
        // Even when the settings page changed this Mac's selection meanwhile.
        assert_eq!(
            rewrite_prompt(&session, prompts::SMART_ID),
            prompts::EMAIL_ID
        );
    }

    #[test]
    fn a_press_while_processing_is_ignored() {
        let mut session = SessionStyle::new();
        session.begin(Some(prompts::SMART_ID.into()), true, None);
        let _ = session.close();
        assert!(!session.step(prompts::EMAIL_ID));
        assert_eq!(
            rewrite_prompt(&session, prompts::EMAIL_ID),
            prompts::SMART_ID
        );
        // The next session starts from the current selection again.
        session.begin(Some(prompts::EMAIL_ID.into()), true, None);
        assert_eq!(session.prompt(), Some(prompts::EMAIL_ID));
    }

    #[test]
    fn an_f1_recording_ignores_presses_until_upgraded_to_f2() {
        let mut session = SessionStyle::new();
        session.begin(Some(prompts::SMART_ID.into()), false, None);
        assert!(!session.step(prompts::EMAIL_ID));
        assert_eq!(session.prompt(), Some(prompts::SMART_ID));
        session.open_for_command();
        assert!(session.step(prompts::EMAIL_ID));
        let _ = session.close();
        assert_eq!(
            rewrite_prompt(&session, prompts::SMART_ID),
            prompts::EMAIL_ID
        );
    }

    #[test]
    fn closing_an_f2_session_reports_its_app_and_style() {
        let mut session = SessionStyle::new();
        session.begin(
            Some(prompts::SMART_ID.into()),
            true,
            Some("com.tinyspeck.slackmacgap".into()),
        );
        assert!(session.step(prompts::EMAIL_ID));
        assert_eq!(
            session.close(),
            Some((
                "com.tinyspeck.slackmacgap".to_string(),
                prompts::EMAIL_ID.to_string()
            ))
        );
        // Closed twice (stop after cancel): reported once.
        assert_eq!(session.close(), None);
        // F1 sessions and sessions without a known app remember nothing.
        session.begin(
            Some(prompts::SMART_ID.into()),
            false,
            Some("com.apple.mail".into()),
        );
        assert_eq!(session.close(), None);
        session.begin(Some(prompts::SMART_ID.into()), true, None);
        assert_eq!(session.close(), None);
    }

    #[test]
    fn short_skip_only_for_cleanup_styles() {
        use prompts::{CLEANUP_ID, EMAIL_ID, SMART_ID, TRANSLATE_ID};
        // Plain cleanup: a short sentence skips the LLM.
        assert!(short_enough_to_skip(Some(CLEANUP_ID), "好的，收到。", 6));
        assert!(short_enough_to_skip(Some(SMART_ID), "我五分鐘後到", 6));
        assert!(short_enough_to_skip(Some(SMART_ID), "OK", 6));
        // Too long, empty, or turned off.
        assert!(!short_enough_to_skip(
            Some(CLEANUP_ID),
            "我們明天下午三點開會",
            6
        ));
        assert!(!short_enough_to_skip(Some(CLEANUP_ID), "。", 6));
        assert!(!short_enough_to_skip(Some(CLEANUP_ID), "好的", 0));
        // Styles that transform the text always get the LLM.
        for style in [
            TRANSLATE_ID,
            EMAIL_ID,
            "atype_chat_reply",
            "atype_formal",
            "atype_bullets",
            "atype_meeting",
            "atype_todo",
            "atype_notice",
            "prompt_1",
        ] {
            assert!(!short_enough_to_skip(Some(style), "謝謝你", 6), "{style}");
        }
        assert!(!short_enough_to_skip(None, "謝謝你", 6));
        // 萬用口令 with a format word is a command, not a cleanup.
        for text in ["翻英文謝謝", "寫成信", "條列重點", "Email 他"] {
            assert!(!short_enough_to_skip(Some(SMART_ID), text, 6), "{text}");
        }
    }

    #[test]
    fn skip_never_applies_to_the_main_hotkey() {
        let mut settings = crate::settings::get_default_settings();
        settings.post_process_selected_prompt_id = Some(prompts::CLEANUP_ID.into());
        let cfg = config::AtypeConfig::default();
        assert!(skip_llm_for_short(&settings, &cfg, true, "好的"));
        assert!(!skip_llm_for_short(&settings, &cfg, false, "好的"));
    }

    #[test]
    fn translate_direction_follows_the_language_spoken() {
        use TranslateTarget::*;
        assert_eq!(TranslateTarget::for_text("我們明天下午開會"), English);
        assert_eq!(TranslateTarget::for_text("我今天push了code"), English);
        assert_eq!(
            TranslateTarget::for_text("這個 API 的 latency 太高"),
            English
        );
        assert_eq!(
            TranslateTarget::for_text("Please send the report to Amy by Friday"),
            Chinese
        );
        assert_eq!(TranslateTarget::for_text("Let's meet at 路易莎"), Chinese);
        assert_eq!(TranslateTarget::for_text("12345"), English);
    }

    #[test]
    fn translate_target_is_added_only_to_the_translate_style() {
        let mut settings = crate::settings::get_default_settings();
        prompts::add_missing(&mut settings.post_process_prompts);
        let body = |s: &crate::settings::AppSettings, id: &str| {
            s.post_process_prompts
                .iter()
                .find(|p| p.id == id)
                .unwrap()
                .prompt
                .clone()
        };
        settings.post_process_selected_prompt_id = Some(prompts::TRANSLATE_ID.into());
        add_translate_target(&mut settings, "Thanks for the update");
        assert!(body(&settings, prompts::TRANSLATE_ID)
            .ends_with("<target_language>台灣正體中文</target_language>\n"));

        let mut settings = crate::settings::get_default_settings();
        prompts::add_missing(&mut settings.post_process_prompts);
        settings.post_process_selected_prompt_id = Some(prompts::TRANSLATE_ID.into());
        add_translate_target(&mut settings, "謝謝你的更新");
        assert!(body(&settings, prompts::TRANSLATE_ID)
            .ends_with("<target_language>英文</target_language>\n"));

        settings.post_process_selected_prompt_id = Some(prompts::EMAIL_ID.into());
        let before = body(&settings, prompts::EMAIL_ID);
        add_translate_target(&mut settings, "謝謝你的更新");
        assert_eq!(body(&settings, prompts::EMAIL_ID), before);
    }

    #[test]
    fn local_text_runs_the_dictionary_then_the_fillers() {
        let mut cfg = config::AtypeConfig {
            dictionary: vec![dictionary::DictEntry {
                term: "iCloud".into(),
                aliases: vec!["iclo".into()],
            }],
            ..config::AtypeConfig::default()
        };
        assert_eq!(local_text("嗯，存在iclo上", &cfg, "auto"), "存在iCloud上");
        assert_eq!(local_text("嗯、iclo", &cfg, "ja"), "嗯、iCloud");
        cfg.filler_removal = false;
        assert_eq!(
            local_text("嗯，存在iclo上", &cfg, "auto"),
            "嗯，存在iCloud上"
        );
    }

    #[test]
    fn model_picker_hides_non_chat_models() {
        let got = chat_models_only(
            [
                "models/gemini-3.1-flash-lite",
                "models/gemini-3.8-live",
                "models/gemini-3.8-flash-tts",
                "models/gemini-3.1-flash-image",
                "models/gemini-embedding-2",
                "models/gemini-2.5-flash-native-audio-latest",
                "models/veo-3.1-generate-preview",
                "models/gemini-3.5-flash",
                "claude-haiku-4-5",
            ]
            .map(String::from)
            .to_vec(),
        );
        assert_eq!(
            got,
            [
                "models/gemini-3.1-flash-lite",
                "models/gemini-3.5-flash",
                "claude-haiku-4-5"
            ]
        );
    }

    #[test]
    fn allowlist_order_and_recommendation() {
        let sv = "handy-computer/SenseVoiceSmall-gguf/SenseVoiceSmall-Q8_0.gguf";
        let qwen = "handy-computer/Qwen3-ASR-0.6B-gguf/Qwen3-ASR-0.6B-Q8_0.gguf";
        assert!(is_recommended_model(sv));
        assert!(!is_recommended_model(qwen));
        assert!(model_rank(sv) < model_rank(qwen));
        assert!(is_allowed_model("sense-voice-int8"));
        assert_eq!(model_rank("parakeet-tdt-0.6b-v3"), MODELS.len());
        assert!(!is_allowed_model("parakeet-tdt-0.6b-v3"));
        assert!(!is_allowed_model(
            "handy-computer/parakeet-unified-en-0.6b-gguf/x.gguf"
        ));
        // A different repo that merely shares a prefix string must not match.
        assert!(!is_allowed_model(
            "handy-computer/SenseVoiceSmall-gguf-other/x.gguf"
        ));
    }
}
