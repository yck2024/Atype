//! Live preview for models that do not stream.
//!
//! While the hotkey is held, the stream worker in
//! `managers::transcription` re-transcribes the audio captured so far with the
//! already-loaded model about once a second and shows the text on the Live
//! recording card. The preview is display-only: the text that gets pasted
//! still comes from the full pass at key release.
//!
//! This file holds the pure parts (when to decode, which audio to decode, how
//! the text accumulates) so they can be tested without a model.

use std::time::{Duration, Instant};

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
pub const WINDOW_SAMPLES: usize = SAMPLE_RATE * 15;

/// Consecutive slow decodes after which previewing stops for the session.
pub const SLOW_STRIKES: u32 = 3;

/// Decides when the next preview decode may run.
///
/// Decodes never overlap (one worker runs them in turn). After each decode the
/// next one waits at least [`TICK`], or twice the last decode time when that
/// is longer, so a slower model previews less often instead of keeping the
/// machine busy. A decode slower than the limit counts as a strike;
/// [`SLOW_STRIKES`] in a row stop the preview for the session.
#[derive(Debug)]
pub struct Scheduler {
    slow_limit: Duration,
    strikes: u32,
    gave_up: bool,
    next_at: Option<Instant>,
}

impl Scheduler {
    /// `cancellable`: an in-flight decode can be aborted at key release, so
    /// it may take up to a whole tick. Otherwise a decode still running at key
    /// release delays the final pass, so the limit is half a tick.
    pub fn new(cancellable: bool) -> Self {
        Self {
            slow_limit: if cancellable { TICK } else { TICK / 2 },
            strikes: 0,
            gave_up: false,
            next_at: None,
        }
    }

    pub fn is_due(&self, now: Instant, window: &Window) -> bool {
        !self.gave_up
            && window.len() >= MIN_WINDOW_SAMPLES
            && window.new_samples() >= MIN_NEW_SAMPLES
            && self.next_at.is_none_or(|at| now >= at)
    }

    /// Record a finished decode. Returns `true` when this decode made the
    /// scheduler give up.
    pub fn record(&mut self, started: Instant, elapsed: Duration) -> bool {
        if elapsed > self.slow_limit {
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

    pub fn len(&self) -> usize {
        self.audio.len()
    }

    pub fn new_samples(&self) -> usize {
        self.audio.len() - self.decoded
    }

    /// The audio to decode now.
    pub fn audio(&self) -> &[f32] {
        &self.audio
    }

    /// Store the text decoded from the first `decoded` samples of the window.
    /// A full window is committed and the next one starts after it.
    pub fn apply(&mut self, decoded: usize, text: &str) {
        let decoded = decoded.min(self.audio.len());
        let text = text.trim();
        if decoded >= WINDOW_SAMPLES {
            self.committed = join(&self.committed, text);
            self.tentative.clear();
            self.audio.drain(..decoded);
            self.decoded = 0;
        } else {
            self.tentative = text.to_string();
            self.decoded = decoded;
        }
    }

    pub fn committed(&self) -> &str {
        &self.committed
    }

    pub fn tentative(&self) -> &str {
        &self.tentative
    }
}

/// Join two pieces of preview text: a space between words of space-separated
/// scripts, nothing between CJK text.
fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    let a_end = a.chars().next_back().unwrap_or(' ');
    let b_start = b.chars().next().unwrap_or(' ');
    if needs_space(a_end) && needs_space(b_start) {
        format!("{a} {b}")
    } else {
        format!("{a}{b}")
    }
}

fn needs_space(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '\'' | '"')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: f32) -> Vec<f32> {
        vec![0.0; (n * SAMPLE_RATE as f32) as usize]
    }

    #[test]
    fn first_decode_waits_for_enough_speech() {
        let s = Scheduler::new(true);
        let mut w = Window::default();
        let now = Instant::now();
        w.push(&secs(0.4));
        assert!(!s.is_due(now, &w));
        w.push(&secs(0.4));
        assert!(s.is_due(now, &w));
    }

    #[test]
    fn decodes_about_once_a_tick_and_only_with_new_audio() {
        let mut s = Scheduler::new(true);
        let mut w = Window::default();
        let t0 = Instant::now();
        w.push(&secs(1.0));
        assert!(s.is_due(t0, &w));
        s.record(t0, Duration::from_millis(200));
        w.apply(w.len(), "hello");

        // Not before the tick, even with new audio.
        w.push(&secs(0.5));
        assert!(!s.is_due(t0 + Duration::from_millis(900), &w));
        assert!(s.is_due(t0 + TICK, &w));

        // After the tick but nothing new (the VAD dropped silence): skip.
        s.record(t0 + TICK, Duration::from_millis(200));
        w.apply(w.len(), "hello there");
        assert!(!s.is_due(t0 + TICK * 3, &w));
    }

    #[test]
    fn slower_decodes_space_out_the_ticks() {
        let mut s = Scheduler::new(true);
        let mut w = Window::default();
        w.push(&secs(2.0));
        let t0 = Instant::now();
        s.record(t0, Duration::from_millis(800));
        assert!(!s.is_due(t0 + Duration::from_millis(1500), &w));
        assert!(s.is_due(t0 + Duration::from_millis(1600), &w));
    }

    #[test]
    fn gives_up_after_consecutive_slow_decodes() {
        let mut s = Scheduler::new(true);
        let t0 = Instant::now();
        let slow = Duration::from_millis(1200);
        assert!(!s.record(t0, slow));
        assert!(!s.record(t0, slow));
        assert!(s.record(t0, slow), "third slow decode gives up");
        assert!(s.gave_up());
        assert!(!s.record(t0, slow), "reports giving up only once");

        let mut w = Window::default();
        w.push(&secs(5.0));
        assert!(!s.is_due(t0 + Duration::from_secs(60), &w));
    }

    #[test]
    fn a_fast_decode_resets_the_strikes() {
        let mut s = Scheduler::new(true);
        let t0 = Instant::now();
        let slow = Duration::from_millis(1200);
        s.record(t0, slow);
        s.record(t0, slow);
        s.record(t0, Duration::from_millis(300));
        assert!(!s.record(t0, slow));
        assert!(!s.record(t0, slow));
        assert!(!s.gave_up());
    }

    #[test]
    fn non_cancellable_engines_have_a_tighter_limit() {
        let mut s = Scheduler::new(false);
        let t0 = Instant::now();
        let d = Duration::from_millis(700);
        s.record(t0, d);
        s.record(t0, d);
        assert!(s.record(t0, d));

        let mut c = Scheduler::new(true);
        c.record(t0, d);
        c.record(t0, d);
        assert!(!c.record(t0, d));
    }

    #[test]
    fn full_windows_are_committed_and_the_next_starts_after_them() {
        let mut w = Window::default();
        w.push(&secs(10.0));
        w.apply(w.len(), " first part ");
        assert_eq!(w.committed(), "");
        assert_eq!(w.tentative(), "first part");

        w.push(&secs(6.0));
        let decoded = w.len();
        // Audio arriving while the decode ran stays for the next window.
        w.push(&secs(0.5));
        w.apply(decoded, "first part done");
        assert_eq!(w.committed(), "first part done");
        assert_eq!(w.tentative(), "");
        assert_eq!(w.len(), SAMPLE_RATE / 2);
        assert_eq!(w.new_samples(), SAMPLE_RATE / 2);

        w.push(&secs(1.0));
        w.apply(w.len(), "second");
        assert_eq!(w.committed(), "first part done");
        assert_eq!(w.tentative(), "second");

        w.push(&secs(15.0));
        w.apply(w.len(), "second part");
        assert_eq!(w.committed(), "first part done second part");
        assert_eq!(w.len(), 0);
    }

    #[test]
    fn joins_cjk_without_spaces() {
        assert_eq!(join("今天開會", "在三樓"), "今天開會在三樓");
        assert_eq!(join("hello.", "World"), "hello. World");
        assert_eq!(join("開會", "Costco"), "開會Costco");
        assert_eq!(join("", "x"), "x");
        assert_eq!(join("x", ""), "x");
    }
}
