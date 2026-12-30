//! Live preview for models that do not stream.
//!
//! While the hotkey is held, the stream worker in
//! `managers::transcription` re-transcribes the audio captured so far with the
//! already-loaded model about once a second and shows the text on the Live
//! recording card. The preview is display-only: the text that gets pasted
//! still comes from transcribing the whole recording at key release.
//!
//! This file holds the pure parts (when to decode, which audio to decode, how
//! the text accumulates) so they can be tested without a model.

use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

/// Audio is 16 kHz mono.
const SAMPLE_RATE: usize = 16_000;

/// Target time between preview decodes.
pub const TICK: Duration = Duration::from_millis(1000);

/// How long the worker waits for audio before re-checking the schedule.
pub const POLL: Duration = Duration::from_millis(50);

/// Speech needed in a window before it is decoded. Whisper tends to invent
/// words for very short clips.
const MIN_WINDOW_SAMPLES: usize = SAMPLE_RATE * 6 / 10;

/// New speech needed since the last decode, so silence (which the VAD drops)
/// does not cause repeated decodes of the same audio.
const MIN_NEW_SAMPLES: usize = SAMPLE_RATE * 3 / 10;

/// Once a window holds this much audio its text is kept as committed and a new
/// window starts, so each decode stays bounded however long the user talks.
const WINDOW_SAMPLES: usize = SAMPLE_RATE * 15;

/// Consecutive slow decodes of a non-cancellable engine after which previewing
/// stops for the session.
pub const SLOW_STRIKES: u32 = 3;

/// Decides when the next preview decode may run.
///
/// Decodes never overlap (one worker runs them in turn). After each decode the
/// next one waits at least [`TICK`], or twice the last decode time when that
/// is longer, so a slower model previews less often instead of keeping the
/// machine busy. A cancellable engine keeps previewing however slow it is,
/// because key release aborts its decode. Release has to wait for a
/// non-cancellable one, so each of its decodes slower than half a tick counts as
/// a strike; [`SLOW_STRIKES`] in a row stop the preview for the session.
#[derive(Debug, Default)]
pub struct Scheduler {
    strikes: u32,
    gave_up: bool,
    next_at: Option<Instant>,
}

impl Scheduler {
    pub fn is_due(&self, now: Instant, window: &Window) -> bool {
        !self.gave_up
            && window.audio().len() >= MIN_WINDOW_SAMPLES
            && (window.audio().len() == WINDOW_SAMPLES
                || window.audio().len() - window.decoded >= MIN_NEW_SAMPLES)
            && self.next_at.is_none_or(|at| now >= at)
    }

    pub fn complete_decode(
        &mut self,
        window: &mut Window,
        started: Instant,
        elapsed: Duration,
        cancellable: bool,
        text: impl FnOnce() -> Option<String>,
    ) -> Option<(String, String)> {
        self.record(started, elapsed, cancellable);
        if self.gave_up {
            return None;
        }
        let text = text();
        window.apply(text.as_deref());
        text.map(|_| window.text())
    }

    /// Record a finished decode. Returns `true` when this decode made the
    /// scheduler give up.
    fn record(&mut self, started: Instant, elapsed: Duration, cancellable: bool) -> bool {
        if !cancellable && elapsed > TICK / 2 {
            self.strikes += 1;
        } else {
            self.strikes = 0;
        }
        self.next_at = Some(started + TICK.max(elapsed * 2));
        if self.strikes >= SLOW_STRIKES && !self.gave_up {
            self.gave_up = true;
            return true;
        }
        false
    }

    pub fn gave_up(&self) -> bool {
        self.gave_up
    }
}

/// The audio of the current window and the preview text so far.
#[derive(Debug, Default)]
pub struct Window {
    /// Audio since the start of the current window.
    audio: Vec<f32>,
    /// How much of `audio` the last decode covered.
    decoded: usize,
    /// Text of earlier, finished windows.
    committed: String,
    /// Text of the current window from its last decode.
    tentative: String,
}

impl Window {
    pub fn push(&mut self, frame: &[f32]) {
        self.audio.extend_from_slice(frame);
    }

    /// The audio to decode now.
    pub fn audio(&self) -> &[f32] {
        &self.audio[..self.audio.len().min(WINDOW_SAMPLES)]
    }

    /// A full window is committed and the next one starts after it.
    pub fn apply(&mut self, text: Option<&str>) {
        if let Some(text) = text {
            self.tentative = text.trim().to_string();
        }
        self.decoded = self.audio().len();
        if self.decoded == WINDOW_SAMPLES {
            self.committed
                .push_str(separator(&self.committed, &self.tentative));
            self.committed.push_str(&self.tentative);
            self.tentative.clear();
            self.audio.drain(..self.decoded);
            self.decoded = 0;
        }
    }

    pub fn text(&self) -> (String, String) {
        let gap = separator(&self.committed, &self.tentative);
        (self.committed.clone(), format!("{gap}{}", self.tentative))
    }
}

pub(crate) fn separator(left: &str, right: &str) -> &'static str {
    let Some(end) = left
        .graphemes(true)
        .next_back()
        .and_then(|g| g.chars().next())
    else {
        return "";
    };
    let Some(start) = right.chars().next() else {
        return "";
    };
    let closes_quote = matches!(end, '"' | '\'') && !leaves_quote_open(left, end);
    let opens_quote = matches!(start, '"' | '\'')
        && !leaves_quote_open(left, start)
        && right
            .trim_start_matches(['"', '\''])
            .chars()
            .next()
            .is_some_and(|c| {
                !c.is_whitespace()
                    && !matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']' | '}')
            });
    if (closes_quote
        || space_separated_word(end)
        || matches!(end, '.' | ',' | '!' | '?' | ';' | ':' | ')' | '»' | '”'))
        && (opens_quote
            || space_separated_word(start)
            || matches!(start, '(' | '¿' | '¡' | '«' | '“'))
    {
        " "
    } else {
        ""
    }
}

fn leaves_quote_open(text: &str, quote: char) -> bool {
    let mut open = false;
    let mut previous: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == quote {
            open = if open {
                previous.is_some_and(char::is_alphanumeric)
                    && chars.peek().is_some_and(|next| next.is_alphanumeric())
            } else {
                previous.is_none_or(|p| p.is_whitespace() || matches!(p, '(' | '[' | '{' | '—'))
            };
        }
        previous = Some(c);
    }
    open
}

fn space_separated_word(c: char) -> bool {
    c.is_alphanumeric()
        && !matches!(c,
            '\u{0e00}'..='\u{0eff}' | '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17ff}' |
            '\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{9fff}' |
            '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9f}' | '\u{1b000}'..='\u{1b16f}' |
            '\u{20000}'..='\u{323af}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: f32) -> Vec<f32> {
        vec![0.0; (n * SAMPLE_RATE as f32) as usize]
    }

    #[test]
    fn first_decode_waits_for_enough_speech() {
        let s = Scheduler::default();
        let mut w = Window::default();
        let now = Instant::now();
        w.push(&secs(0.4));
        assert!(!s.is_due(now, &w));
        w.push(&secs(0.4));
        assert!(s.is_due(now, &w));
    }

    #[test]
    fn decodes_about_once_a_tick_and_only_with_new_audio() {
        let mut s = Scheduler::default();
        let mut w = Window::default();
        let t0 = Instant::now();
        w.push(&secs(1.0));
        assert!(s.is_due(t0, &w));
        s.record(t0, Duration::from_millis(200), true);
        w.apply(Some("hello"));

        // Not before the tick, even with new audio.
        w.push(&secs(0.5));
        assert!(!s.is_due(t0 + Duration::from_millis(900), &w));
        assert!(s.is_due(t0 + TICK, &w));

        // After the tick but nothing new (the VAD dropped silence): skip.
        s.record(t0 + TICK, Duration::from_millis(200), true);
        w.apply(Some("hello there"));
        assert!(!s.is_due(t0 + TICK * 3, &w));
    }

    #[test]
    fn slower_decodes_space_out_the_ticks() {
        let mut s = Scheduler::default();
        let mut w = Window::default();
        w.push(&secs(2.0));
        let t0 = Instant::now();
        s.record(t0, Duration::from_millis(800), true);
        assert!(!s.is_due(t0 + Duration::from_millis(1500), &w));
        assert!(s.is_due(t0 + Duration::from_millis(1600), &w));
    }

    /// Breeze ASR on an M6 takes about 1.1 s for a nearly full window.
    #[test]
    fn a_slow_cancellable_model_keeps_previewing_less_often() {
        let mut s = Scheduler::default();
        let mut w = Window::default();
        let slow = Duration::from_millis(1150);
        let mut now = Instant::now();
        w.push(&secs(12.0));
        for text in ["one", "one two", "one two three", "one two three four"] {
            w.push(&secs(0.5));
            assert!(s.is_due(now, &w), "no decode for {text:?}");
            let shown = s.complete_decode(&mut w, now, slow, true, || Some(text.into()));
            assert_eq!(shown, Some(("".into(), text.into())));
            w.push(&secs(0.3));
            assert!(!s.is_due(now + slow * 2 - Duration::from_millis(1), &w));
            now += slow * 2;
        }
        assert!(!s.gave_up());
    }

    #[test]
    fn gives_up_after_consecutive_slow_decodes() {
        let mut s = Scheduler::default();
        let t0 = Instant::now();
        let slow = Duration::from_millis(1200);
        assert!(!s.record(t0, slow, false));
        assert!(!s.record(t0, slow, false));
        assert!(s.record(t0, slow, false), "third slow decode gives up");
        assert!(s.gave_up());
        assert!(!s.record(t0, slow, false), "reports giving up only once");

        let mut w = Window::default();
        w.push(&secs(5.0));
        assert!(!s.is_due(t0 + Duration::from_secs(60), &w));
    }

    #[test]
    fn a_blank_third_slow_decode_does_not_replace_the_visible_snapshot() {
        let mut s = Scheduler::default();
        let mut w = Window::default();
        let start = Instant::now();
        let slow = Duration::from_millis(550);
        let mut shown = (String::new(), String::new());
        for (i, text) in ["hello", "hello there", " "].into_iter().enumerate() {
            w.push(&secs(1.0));
            if let Some(snapshot) =
                s.complete_decode(&mut w, start + TICK * (i as u32 * 2), slow, false, || {
                    Some(text.into())
                })
            {
                shown = snapshot;
            }
        }
        assert!(s.gave_up());
        assert_eq!(shown, ("".into(), "hello there".into()));
        assert_eq!(w.text(), shown);
    }

    #[test]
    fn a_fast_decode_resets_the_strikes() {
        let mut s = Scheduler::default();
        let t0 = Instant::now();
        let slow = Duration::from_millis(1200);
        s.record(t0, slow, false);
        s.record(t0, slow, false);
        s.record(t0, Duration::from_millis(300), false);
        assert!(!s.record(t0, slow, false));
        assert!(!s.record(t0, slow, false));
        assert!(!s.gave_up());
    }

    #[test]
    fn only_non_cancellable_engines_give_up() {
        let mut s = Scheduler::default();
        let t0 = Instant::now();
        let d = Duration::from_millis(700);
        s.record(t0, d, false);
        s.record(t0, d, false);
        assert!(s.record(t0, d, false));

        let mut c = Scheduler::default();
        for _ in 0..SLOW_STRIKES * 2 {
            assert!(!c.record(t0, Duration::from_secs(5), true));
        }
    }

    #[test]
    fn full_windows_are_committed_and_the_next_starts_after_them() {
        let mut w = Window::default();
        w.push(&secs(10.0));
        w.apply(Some(" first part "));
        assert_eq!(w.text(), ("".into(), "first part".into()));

        w.push(&secs(5.0));
        w.push(&vec![1.0; SAMPLE_RATE]);
        assert_eq!(w.audio().len(), WINDOW_SAMPLES);
        assert!(w.audio().iter().all(|sample| *sample == 0.0));
        w.apply(Some("first part done"));
        assert_eq!(w.text(), ("first part done".into(), "".into()));
        assert_eq!(w.audio(), vec![1.0; SAMPLE_RATE]);

        w.apply(Some("second"));
        assert_eq!(w.text(), ("first part done".into(), " second".into()));
        w.push(&secs(14.0));
        w.apply(Some("second part"));
        assert_eq!(w.text(), ("first part done second part".into(), "".into()));
        assert!(w.audio().is_empty());
    }

    #[test]
    fn a_failed_full_window_keeps_visible_words_and_advances_to_new_audio() {
        let s = Scheduler::default();
        let mut w = Window::default();
        w.push(&secs(14.875));
        w.apply(Some("last visible words"));
        w.push(&secs(0.125));
        assert!(s.is_due(Instant::now(), &w));
        w.push(&vec![1.0; SAMPLE_RATE]);
        assert_eq!(w.audio().len(), WINDOW_SAMPLES);
        w.apply(None);
        assert_eq!(w.text(), ("last visible words".into(), "".into()));
        assert_eq!(w.audio(), vec![1.0; SAMPLE_RATE]);
        assert!(s.is_due(Instant::now(), &w));
    }

    #[test]
    fn visible_window_boundaries_survive_commit() {
        for (first, second, gap) in [
            ("está", "bien", " "),
            ("esta\u{301}", "bien", " "),
            ("привіт", "світе", " "),
            ("今天開會", "在三樓", ""),
            ("開會", "Costco", ""),
            ("Costco", "開會", ""),
            ("hello.", "World", " "),
            ("He said \"yes\"", "and left.", " "),
            ("He said", "\"yes\"", " "),
            ("He said \"", "yes\"", ""),
            ("He said \"yes", "\" and left.", ""),
            ("He said \"wait", "\"—then left.", ""),
            ("He said 'don't", "'—then left.", ""),
            ("the boys' room", "'yes'", " "),
            ("He said 'yes'", "and left.", " "),
            ("He said", "'yes'", " "),
            ("hello", ", world", ""),
        ] {
            let mut w = Window::default();
            w.push(&secs(15.0));
            w.apply(Some(first));
            w.push(&secs(1.0));
            w.apply(Some(second));
            assert_eq!(w.text(), (first.into(), format!("{gap}{second}")));
            w.push(&secs(14.0));
            w.apply(Some(second));
            assert_eq!(w.text(), (format!("{first}{gap}{second}"), "".into()));
        }
    }
}
