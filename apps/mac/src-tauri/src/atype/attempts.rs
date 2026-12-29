//! What the LLM step did: one row in `history.db` per model asked, shown under
//! the history entry and summed up at the top of the History page. A row holds
//! no dictated text, key, address or error body. See
//! `docs/adr/0004-llm-history.md`.

use crate::atype::request_fields::Note;
use crate::managers::history::HistoryManager;
use crate::settings::AppSettings;
use rusqlite::{params, Connection, Row};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long the numbers of a deleted entry are kept.
pub const KEEP_DAYS: i64 = 30;
/// Tries before a rate is shown.
pub const MIN_TRIES: u32 = 10;
/// Answers before a usual time is shown.
pub const MIN_ANSWERS: u32 = 5;
/// Failures before a most common reason is shown.
pub const MIN_FAILURES: u32 = 3;
/// Longest "short" and "medium" text, in characters sent.
const SHORT_CHARS: u32 = 50;
const MEDIUM_CHARS: u32 = 200;
const DAY_SECS: i64 = 24 * 60 * 60;

/// A value stored as a short word.
macro_rules! word_enum {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $word:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            fn word(self) -> &'static str {
                match self {
                    $(Self::$variant => $word),+
                }
            }

            fn parse(word: &str) -> Option<Self> {
                match word {
                    $($word => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

word_enum!(Role {
    Main = "main",
    Fallback = "fallback",
});

word_enum!(
    /// Which hotkey (and so which time budget) asked.
    CallPath {
        Main = "main",
        Command = "command",
        Retry = "retry",
    }
);

word_enum!(
    /// Why a model gave no answer.
    ErrorKind {
        Connect = "connect",
        Timeout = "timeout",
        Http = "http",
        Unusable = "unusable",
        NotSetUp = "not_set_up",
        Cancelled = "cancelled",
    }
);

/// One failure of a request: the kind and, for an error answer, its status.
pub type Why = (ErrorKind, Option<u16>);

/// One model asked, as the History page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LlmAttempt {
    /// The attempts of one rewrite share it.
    pub call_id: i64,
    pub timestamp: i64,
    pub provider_id: String,
    pub model: String,
    pub role: Role,
    /// 1 for the model asked first.
    pub position: u32,
    pub duration_ms: u32,
    /// The longest this attempt was allowed to take.
    pub limit_ms: u32,
    /// `None`: it answered.
    pub error: Option<ErrorKind>,
    pub http_status: Option<u16>,
    /// The safe part of a refusal (see `atype::request_fields`), or `length`
    /// for an answer cut off.
    pub reason: Option<String>,
    /// The user's own request parameters were refused with this status, so
    /// they were left out.
    pub fields_refused: Option<u16>,
    /// Characters of the text given to the model.
    pub chars: u32,
    pub path: CallPath,
}

/// One rewrite: what was asked for and every model tried.
#[derive(Debug, Clone)]
pub struct Call {
    pub id: i64,
    pub path: CallPath,
    /// The main model at the time, asked or not.
    pub main_provider: String,
    pub main_model: String,
    pub budget_ms: u32,
    pub chars: u32,
    pub attempts: Vec<LlmAttempt>,
}

/// Collects the attempts of one rewrite. It is shared and outlives the future
/// doing the work, so a cancelled one is still recorded.
#[derive(Debug, Clone)]
pub struct Recorder(Arc<Mutex<Call>>);

fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

/// Provider and model that `settings` selects.
pub fn selected_model(settings: &AppSettings) -> (String, String) {
    let id = settings
        .active_post_process_provider()
        .map(|p| p.id.clone())
        .unwrap_or_default();
    let model = settings
        .post_process_models
        .get(&id)
        .map(|m| m.trim().to_string())
        .unwrap_or_default();
    (id, model)
}

impl Recorder {
    pub fn new(path: CallPath) -> Self {
        Self(Arc::new(Mutex::new(Call {
            id: chrono::Utc::now().timestamp_micros(),
            path,
            main_provider: String::new(),
            main_model: String::new(),
            budget_ms: 0,
            chars: 0,
            attempts: Vec::new(),
        })))
    }

    fn call(&self) -> MutexGuard<'_, Call> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The rewrite is about to start, with the main model of `settings`.
    pub fn begin(&self, settings: &AppSettings, budget: Duration, text: &str) {
        let (provider, model) = selected_model(settings);
        let mut call = self.call();
        call.main_provider = provider;
        call.main_model = model;
        call.budget_ms = millis(budget);
        call.chars = if text.trim().is_empty() {
            0
        } else {
            u32::try_from(text.chars().count()).unwrap_or(u32::MAX)
        };
    }

    /// One attempt starts. Dropped without [`Pending::finish`], it was
    /// cancelled.
    pub fn start(&self, role: Role, settings: &AppSettings, limit: Duration) -> Pending {
        let (provider_id, model) = selected_model(settings);
        Pending {
            recorder: self.clone(),
            attempt: Some((role, provider_id, model, millis(limit))),
            started: Instant::now(),
            note: Note::default(),
        }
    }

    /// A model that could not be asked at all.
    pub fn not_set_up(&self, role: Role, settings: &AppSettings, limit: Duration) {
        self.start(role, settings, limit)
            .finish(Some((ErrorKind::NotSetUp, None)));
    }

    /// The id to keep with the history entry, when any model was tried.
    pub fn call_id(&self) -> Option<i64> {
        let call = self.call();
        (!call.attempts.is_empty()).then_some(call.id)
    }

    /// The call with its attempts, once; `None` when there is nothing to save.
    pub fn take(&self) -> Option<Call> {
        let mut call = self.call();
        if call.attempts.is_empty() {
            return None;
        }
        let mut taken = call.clone();
        taken.attempts = std::mem::take(&mut call.attempts);
        Some(taken)
    }
}

/// An attempt in progress.
pub struct Pending {
    recorder: Recorder,
    attempt: Option<(Role, String, String, u32)>,
    started: Instant,
    note: Note,
}

impl Pending {
    /// What came back besides the outcome.
    pub fn noted(mut self, note: &Note) -> Self {
        self.note = note.clone();
        self
    }

    pub fn finish(mut self, why: Option<Why>) {
        self.save(why);
    }

    fn save(&mut self, why: Option<Why>) {
        let Some((role, provider_id, model, limit_ms)) = self.attempt.take() else {
            return;
        };
        let mut call = self.recorder.call();
        // Without text nothing is sent, so there is nothing to record.
        if call.chars == 0 {
            return;
        }
        let attempt = LlmAttempt {
            call_id: call.id,
            timestamp: chrono::Utc::now().timestamp(),
            provider_id,
            model,
            role,
            position: call.attempts.len() as u32 + 1,
            duration_ms: millis(self.started.elapsed()),
            limit_ms,
            error: why.map(|(kind, _)| kind),
            http_status: why.and_then(|(_, status)| status),
            reason: self.note.reason.take(),
            fields_refused: self.note.fields_refused,
            chars: call.chars,
            path: call.path,
        };
        call.attempts.push(attempt);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.save(Some((ErrorKind::Cancelled, None)));
    }
}

/// Saves a recorder's attempts when dropped, so that every way out of a
/// dictation records them. The write runs on its own thread and nothing waits
/// for it: it cannot hold up the paste or the next dictation.
pub struct Flush {
    history: Arc<HistoryManager>,
    recorder: Recorder,
    entry_id: Option<i64>,
}

impl Flush {
    pub fn new(history: Arc<HistoryManager>, recorder: Recorder) -> Self {
        Self {
            history,
            recorder,
            entry_id: None,
        }
    }

    /// The history entry the attempts belong to.
    pub fn entry(&mut self, id: i64) {
        self.entry_id = Some(id);
    }
}

impl Drop for Flush {
    fn drop(&mut self) {
        if let Some(call) = self.recorder.take() {
            let (history, entry_id) = (self.history.clone(), self.entry_id);
            tauri::async_runtime::spawn_blocking(move || history.save_llm_call(entry_id, call));
        }
    }
}

/// Save one call. `entry_id` is kept only if that entry still exists.
pub fn insert(conn: &mut Connection, entry_id: Option<i64>, call: &Call) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for a in &call.attempts {
        tx.execute(
            "INSERT INTO llm_attempts (
                entry_id, call_id, timestamp, provider_id, model, role, position,
                duration_ms, limit_ms, outcome, error_kind, http_status, chars,
                path, budget_ms, main_provider_id, main_model, reason, fields_refused,
                orphaned_at
            ) VALUES (
                (SELECT id FROM transcription_history WHERE id = ?1),
                ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                ?18, ?19,
                CASE WHEN EXISTS (SELECT 1 FROM transcription_history WHERE id = ?1)
                     THEN NULL ELSE ?3 END
            )",
            params![
                entry_id,
                a.call_id,
                a.timestamp,
                a.provider_id,
                a.model,
                a.role.word(),
                a.position,
                a.duration_ms,
                a.limit_ms,
                if a.error.is_none() {
                    "answered"
                } else {
                    "failed"
                },
                a.error.map(ErrorKind::word),
                a.http_status,
                a.chars,
                a.path.word(),
                call.budget_ms,
                call.main_provider,
                call.main_model,
                a.reason,
                a.fields_refused,
            ],
        )?;
    }
    tx.commit()
}

fn read(row: &Row<'_>) -> rusqlite::Result<LlmAttempt> {
    Ok(LlmAttempt {
        call_id: row.get("call_id")?,
        timestamp: row.get("timestamp")?,
        provider_id: row.get("provider_id")?,
        model: row.get("model")?,
        role: Role::parse(&row.get::<_, String>("role")?).unwrap_or(Role::Main),
        position: row.get("position")?,
        duration_ms: row.get("duration_ms")?,
        limit_ms: row.get("limit_ms")?,
        error: row
            .get::<_, Option<String>>("error_kind")?
            .map(|w| ErrorKind::parse(&w).unwrap_or(ErrorKind::Unusable)),
        http_status: row.get("http_status")?,
        reason: row.get("reason")?,
        fields_refused: row.get("fields_refused")?,
        chars: row.get("chars")?,
        path: CallPath::parse(&row.get::<_, String>("path")?).unwrap_or(CallPath::Main),
    })
}

/// The attempts kept for one history entry, oldest call first.
pub fn for_entry(conn: &Connection, entry_id: i64) -> rusqlite::Result<Vec<LlmAttempt>> {
    conn.prepare_cached(
        "SELECT * FROM llm_attempts WHERE entry_id = ?1 ORDER BY call_id, position",
    )?
    .query_map(params![entry_id], read)?
    .collect()
}

/// SQL: the entry `h` had a fallback step in or a model fail.
pub const HAS_PROBLEM: &str = "EXISTS (SELECT 1 FROM llm_attempts a WHERE a.entry_id = h.id
    AND (a.role = 'fallback' OR a.outcome != 'answered' OR a.fields_refused IS NOT NULL))";

/// Drop the numbers whose entry has been gone for [`KEEP_DAYS`] days.
pub fn purge(conn: &Connection, now: i64) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM llm_attempts WHERE entry_id IS NULL AND orphaned_at < ?1",
        params![now - KEEP_DAYS * DAY_SECS],
    )
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Tries {
    pub tries: u32,
    pub answered: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TopFailure {
    pub error: ErrorKind,
    pub http_status: Option<u16>,
    pub count: u32,
}

/// Answer rate by length, within one hotkey and time limit: a shorter limit
/// must not look like long text failing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LengthRates {
    pub path: CallPath,
    pub limit_ms: u32,
    pub short: Tries,
    pub medium: Tries,
    pub long: Tries,
}

/// What the recent calls of the current main model say.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LlmPatterns {
    pub days: u32,
    pub provider_id: String,
    pub model: String,
    /// Any attempt is stored at all, for any model and age.
    pub has_data: bool,
    /// Calls that really asked the main model, and how many it answered.
    pub main: Tries,
    /// Middle time of the answers; `None` below [`MIN_ANSWERS`].
    pub usual_ms: Option<u32>,
    /// All calls, how many of them the fallback answered, and how many never
    /// asked the main model (order reversed).
    pub calls: u32,
    pub fallback_answered: u32,
    pub main_not_asked: u32,
    /// Whether any of those calls involved a fallback.
    pub fallback_seen: bool,
    pub failures: u32,
    /// `None` below [`MIN_FAILURES`].
    pub top_failure: Option<TopFailure>,
    pub length: Option<LengthRates>,
    pub min_tries: u32,
    pub min_answers: u32,
}

/// Patterns over the last `days` days for one main model. Re-transcribing the
/// same recording again and again is not counted, nor is an attempt that was
/// cancelled or never sent.
pub fn patterns(
    conn: &Connection,
    provider_id: &str,
    model: &str,
    days: u32,
    now: i64,
) -> rusqlite::Result<LlmPatterns> {
    let has_data = conn.query_row("SELECT EXISTS (SELECT 1 FROM llm_attempts)", [], |row| {
        row.get(0)
    })?;
    let since = now - i64::from(days.min(KEEP_DAYS as u32)) * DAY_SECS;
    let attempts: Vec<LlmAttempt> = conn
        .prepare(
            "SELECT * FROM llm_attempts WHERE timestamp >= ?1
                AND path != 'retry' AND main_provider_id = ?2 AND main_model = ?3
             ORDER BY call_id, position",
        )?
        .query_map(params![since, provider_id, model], read)?
        .collect::<rusqlite::Result<_>>()?;

    let mut result = summarise(&attempts);
    result.days = days;
    result.provider_id = provider_id.to_string();
    result.model = model.to_string();
    result.has_data = has_data;
    Ok(result)
}

fn summarise(attempts: &[LlmAttempt]) -> LlmPatterns {
    let was_asked =
        |a: &LlmAttempt| !matches!(a.error, Some(ErrorKind::Cancelled | ErrorKind::NotSetUp));
    let mut result = LlmPatterns {
        min_tries: MIN_TRIES,
        min_answers: MIN_ANSWERS,
        ..LlmPatterns::default()
    };

    let mut calls: HashMap<i64, Vec<&LlmAttempt>> = HashMap::new();
    for attempt in attempts {
        calls.entry(attempt.call_id).or_default().push(attempt);
    }
    for call in calls.values().filter(|c| c.iter().any(|a| was_asked(a))) {
        result.calls += 1;
        let fallback = || call.iter().filter(|a| a.role == Role::Fallback);
        result.fallback_seen |= fallback().next().is_some();
        result.fallback_answered += u32::from(fallback().any(|a| a.error.is_none()));
        result.main_not_asked += u32::from(!call.iter().any(|a| a.role == Role::Main));
    }

    let main: Vec<&LlmAttempt> = attempts
        .iter()
        .filter(|a| a.role == Role::Main && was_asked(a))
        .collect();
    let mut durations = Vec::new();
    // Each HTTP status is its own reason, so a count never mixes them.
    let mut reasons: HashMap<(&'static str, Option<u16>), (ErrorKind, u32)> = HashMap::new();
    let mut groups: HashMap<(&'static str, u32), Vec<&LlmAttempt>> = HashMap::new();
    for a in &main {
        result.main.tries += 1;
        match a.error {
            None => {
                result.main.answered += 1;
                durations.push(a.duration_ms);
            }
            Some(error) => {
                result.failures += 1;
                reasons
                    .entry((error.word(), a.http_status))
                    .or_insert((error, 0))
                    .1 += 1;
            }
        }
        groups
            .entry((a.path.word(), a.limit_ms))
            .or_default()
            .push(a);
    }

    if durations.len() >= MIN_ANSWERS as usize {
        durations.sort_unstable();
        let mid = durations.len() / 2;
        result.usual_ms = Some(if durations.len() % 2 == 0 {
            durations[mid - 1].midpoint(durations[mid])
        } else {
            durations[mid]
        });
    }

    if result.failures >= MIN_FAILURES {
        result.top_failure = reasons
            .into_iter()
            .max_by_key(|((word, status), (_, count))| (*count, std::cmp::Reverse(*word), *status))
            .map(|((_, http_status), (error, count))| TopFailure {
                error,
                http_status,
                count,
            });
    }

    result.length = groups
        .into_iter()
        .max_by_key(|(key, group)| (group.len(), *key))
        .map(|(_, group)| {
            let mut rates = LengthRates {
                path: group[0].path,
                limit_ms: group[0].limit_ms,
                short: Tries::default(),
                medium: Tries::default(),
                long: Tries::default(),
            };
            for a in group {
                let bucket = match a.chars {
                    0..=SHORT_CHARS => &mut rates.short,
                    c if c <= MEDIUM_CHARS => &mut rates.medium,
                    _ => &mut rates.long,
                };
                bucket.tries += 1;
                bucket.answered += u32::from(a.error.is_none());
            }
            rates
        });

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One attempt of the main model (or the fallback) in call `call_id`.
    fn attempt(call_id: i64, role: Role, error: Option<ErrorKind>) -> LlmAttempt {
        LlmAttempt {
            call_id,
            timestamp: 0,
            provider_id: "p".into(),
            model: "m".into(),
            role,
            position: 1,
            duration_ms: 1000,
            limit_ms: 4000,
            error,
            http_status: None,
            reason: None,
            fields_refused: None,
            chars: 20,
            path: CallPath::Command,
        }
    }

    fn main_calls(range: std::ops::Range<i64>, error: Option<ErrorKind>) -> Vec<LlmAttempt> {
        range.map(|i| attempt(i, Role::Main, error)).collect()
    }

    #[test]
    fn a_usual_time_needs_five_answers_and_is_their_middle() {
        let mut attempts = main_calls(0..4, None);
        assert_eq!(summarise(&attempts).usual_ms, None);
        attempts.push(attempt(4, Role::Main, None));
        for (a, ms) in attempts.iter_mut().zip([900, 100, 5000, 1200, 1100]) {
            a.duration_ms = ms;
        }
        assert_eq!(summarise(&attempts).usual_ms, Some(1100));
        let mut sixth = attempt(5, Role::Main, None);
        sixth.duration_ms = 1300;
        attempts.push(sixth);
        assert_eq!(summarise(&attempts).usual_ms, Some(1150));
    }

    #[test]
    fn a_common_reason_needs_three_failures() {
        let mut attempts = main_calls(0..2, Some(ErrorKind::Timeout));
        let two = summarise(&attempts);
        assert_eq!((two.failures, two.top_failure), (2, None));

        // Each status is its own reason: a 401 or 503 is never counted as 502.
        for (i, status) in [(2, 502), (3, 502), (4, 502), (5, 503), (6, 401)] {
            let mut a = attempt(i, Role::Main, Some(ErrorKind::Http));
            a.http_status = Some(status);
            attempts.push(a);
        }
        assert_eq!(
            summarise(&attempts).top_failure,
            Some(TopFailure {
                error: ErrorKind::Http,
                http_status: Some(502),
                count: 3
            })
        );
    }

    #[test]
    fn cancelled_and_unsent_attempts_do_not_count_against_the_model() {
        let mut attempts = main_calls(0..3, None);
        attempts.push(attempt(3, Role::Main, Some(ErrorKind::Cancelled)));
        attempts.push(attempt(4, Role::Main, Some(ErrorKind::NotSetUp)));
        // Failed, then cancelled during the fallback: the failure counts.
        attempts.push(attempt(5, Role::Main, Some(ErrorKind::Connect)));
        attempts.push(attempt(5, Role::Fallback, Some(ErrorKind::Cancelled)));
        let result = summarise(&attempts);
        assert_eq!(
            result.main,
            Tries {
                tries: 4,
                answered: 3
            }
        );
        assert_eq!(result.calls, 4);
        assert_eq!(result.failures, 1);
    }

    #[test]
    fn calls_that_skipped_the_main_model_show_up_as_fallback_answers() {
        let mut attempts = main_calls(0..2, None);
        attempts.push(attempt(2, Role::Main, Some(ErrorKind::Timeout)));
        attempts.push(attempt(2, Role::Fallback, None));
        // Reversed order: the main model was not asked.
        attempts.push(attempt(3, Role::Fallback, None));
        attempts.push(attempt(4, Role::Fallback, None));
        let result = summarise(&attempts);
        assert_eq!(
            result.main,
            Tries {
                tries: 3,
                answered: 2
            }
        );
        assert_eq!(result.calls, 5);
        assert_eq!(result.fallback_answered, 3);
        assert_eq!(result.main_not_asked, 2);
        assert!(result.fallback_seen);
        assert!(!summarise(&main_calls(0..2, None)).fallback_seen);
    }

    #[test]
    fn length_rates_use_one_hotkey_and_limit() {
        let mut attempts = Vec::new();
        for (i, (chars, error)) in [
            (50, None),
            (51, None),
            (200, Some(ErrorKind::Timeout)),
            (201, Some(ErrorKind::Timeout)),
        ]
        .into_iter()
        .enumerate()
        {
            let mut a = attempt(i as i64, Role::Main, error);
            a.chars = chars;
            attempts.push(a);
        }
        // A shorter limit on the other hotkey stays out of the buckets.
        let mut other = attempt(9, Role::Main, Some(ErrorKind::Timeout));
        (other.path, other.limit_ms, other.chars) = (CallPath::Main, 1500, 500);
        attempts.push(other);

        let length = summarise(&attempts).length.unwrap();
        assert_eq!((length.path, length.limit_ms), (CallPath::Command, 4000));
        let tries = |t: Tries| (t.tries, t.answered);
        assert_eq!(tries(length.short), (1, 1));
        assert_eq!(tries(length.medium), (2, 1));
        assert_eq!(tries(length.long), (1, 0));
        assert_eq!(summarise(&[]).length, None);
    }

    /// After the wait for the main model is changed, old and new attempts of
    /// one hotkey are not compared by length together.
    #[test]
    fn length_rates_do_not_mix_two_waits() {
        let mut attempts = main_calls(0..3, Some(ErrorKind::Timeout));
        let mut longer = main_calls(3..5, None);
        longer.iter_mut().for_each(|a| a.limit_ms = 8000);
        attempts.extend(longer);

        let length = summarise(&attempts).length.unwrap();
        assert_eq!(length.limit_ms, 4000);
        assert_eq!((length.short.tries, length.short.answered), (3, 0));
    }

    #[test]
    fn patterns_cover_the_asked_days_and_the_current_main_model() {
        let mut conn = Connection::open_in_memory().unwrap();
        rusqlite_migration::Migrations::new(crate::managers::history::MIGRATIONS.to_vec())
            .to_latest(&mut conn)
            .unwrap();
        let now = 100 * DAY_SECS;
        let save = |conn: &mut Connection, id: i64, days_ago: i64, model: &str, path| {
            let mut a = attempt(id, Role::Main, None);
            a.timestamp = now - days_ago * DAY_SECS;
            a.path = path;
            let call = Call {
                id,
                path,
                main_provider: "p".into(),
                main_model: model.into(),
                budget_ms: 12_000,
                chars: 20,
                attempts: vec![a],
            };
            insert(conn, None, &call).unwrap();
        };
        let empty = patterns(&conn, "p", "m", 7, now).unwrap();
        assert!(!empty.has_data);

        save(&mut conn, 1, 1, "m", CallPath::Command);
        save(&mut conn, 2, 8, "m", CallPath::Command);
        save(&mut conn, 3, 1, "other", CallPath::Command);
        save(&mut conn, 4, 1, "m", CallPath::Retry);

        let week = patterns(&conn, "p", "m", 7, now).unwrap();
        assert!(week.has_data);
        assert_eq!((week.days, week.main.tries, week.calls), (7, 1, 1));
        assert_eq!(week.min_tries, MIN_TRIES);
        assert_eq!(patterns(&conn, "p", "m", 30, now).unwrap().main.tries, 2);
    }
}
