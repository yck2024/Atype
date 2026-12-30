//! Long recordings on SenseVoice.
//!
//! SenseVoice is made for clips of about 30 s. Given a longer recording in one
//! pass it drops words all through the text, so the recording is cut at a quiet
//! point at least every 15 s, each piece is transcribed on its own and the
//! texts are joined.

use super::live_preview::separator;
use anyhow::Result;
use std::borrow::Cow;

/// Audio is 16 kHz mono.
const SAMPLE_RATE: usize = 16_000;

/// The longest piece handed to the model, the same as a live preview window.
const MAX_SAMPLES: usize = SAMPLE_RATE * 15;

/// How far back from [`MAX_SAMPLES`] a quiet point is looked for.
const SEARCH_SAMPLES: usize = SAMPLE_RATE * 6;

/// Length of the quiet stretch a cut goes in the middle of (200 ms).
const QUIET_SAMPLES: usize = SAMPLE_RATE / 5;

/// How far apart the candidate stretches start (20 ms).
const STEP_SAMPLES: usize = SAMPLE_RATE / 50;

/// A shorter last piece is padded with silence up to this.
const MIN_SAMPLES: usize = SAMPLE_RATE;

/// Cut `audio` into pieces no longer than [`MAX_SAMPLES`], each cut at the
/// quietest point in the last [`SEARCH_SAMPLES`] before that limit. The pieces
/// put together are `audio` again.
fn split(audio: &[f32]) -> Vec<&[f32]> {
    let energy = |window: &[f32]| window.iter().map(|x| x * x).sum::<f32>();
    let mut rest = audio;
    let mut pieces = Vec::new();
    while rest.len() > MAX_SAMPLES {
        let start = (MAX_SAMPLES - SEARCH_SAMPLES..=MAX_SAMPLES - QUIET_SAMPLES)
            .step_by(STEP_SAMPLES)
            .min_by(|&a, &b| {
                energy(&rest[a..a + QUIET_SAMPLES]).total_cmp(&energy(&rest[b..b + QUIET_SAMPLES]))
            })
            .expect("the search range is not empty");
        let (piece, tail) = rest.split_at(start + QUIET_SAMPLES / 2);
        pieces.push(piece);
        rest = tail;
    }
    pieces.push(rest);
    pieces
}

/// Transcribe `audio` piece by piece with `run`, which returns the text and the
/// detected language of what it is given. Audio that fits in one piece goes to
/// `run` as it is and its answer is returned untouched.
///
/// The language is the first piece's. One failed piece fails the whole
/// recording, so part of a dictation is never taken for all of it.
pub fn transcribe(
    audio: &[f32],
    mut run: impl FnMut(&[f32]) -> Result<(String, Option<String>)>,
) -> Result<(String, Option<String>)> {
    let pieces = split(audio);
    if pieces.len() == 1 {
        return run(audio);
    }

    let mut text = String::new();
    let mut language = None;
    for (index, piece) in pieces.into_iter().enumerate() {
        let mut piece = Cow::Borrowed(piece);
        if piece.len() < MIN_SAMPLES {
            piece.to_mut().resize(MIN_SAMPLES, 0.0);
        }
        let (part, detected) = run(&piece)?;
        if index == 0 {
            language = detected;
        }
        let part = part.trim();
        if !part.is_empty() {
            text.push_str(separator(&text, part));
            text.push_str(part);
        }
    }
    Ok((text, language))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A steady loud signal whose samples differ from their neighbours.
    fn speech(samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|i| if i % 2 == 0 { 0.5 } else { -0.5 } + (i % 997) as f32 * 1e-5)
            .collect()
    }

    fn secs(n: usize) -> usize {
        n * SAMPLE_RATE
    }

    /// Run [`transcribe`] with each piece answered from `parts` in turn.
    fn joined(audio: &[f32], parts: &[&str]) -> String {
        let mut parts = parts.iter();
        transcribe(audio, |_| Ok((parts.next().unwrap().to_string(), None)))
            .unwrap()
            .0
    }

    #[test]
    fn short_audio_stays_one_piece() {
        for len in [1, SAMPLE_RATE / 2, secs(15)] {
            let audio = speech(len);
            assert_eq!(split(&audio), vec![&audio[..]]);
        }
    }

    #[test]
    fn empty_audio_is_one_empty_piece() {
        assert_eq!(split(&[]), vec![&[] as &[f32]]);
    }

    #[test]
    fn no_piece_is_over_the_limit_and_no_sample_is_lost_or_repeated() {
        for len in [secs(15) + 1, secs(31), secs(300) + 123] {
            let audio = speech(len);
            let pieces = split(&audio);
            assert!(pieces.len() > 1);
            assert!(pieces.iter().all(|p| p.len() <= MAX_SAMPLES));
            assert_eq!(pieces.concat(), audio);
        }
    }

    #[test]
    fn cuts_land_in_quiet_gaps() {
        let mut audio = speech(secs(30));
        // 300 ms of silence at 11 s and at 23 s.
        let gaps = [secs(11), secs(23)].map(|at| at..at + SAMPLE_RATE * 3 / 10);
        for gap in gaps.clone() {
            audio[gap].fill(0.0);
        }
        let mut at = 0;
        let cuts: Vec<usize> = split(&audio)
            .iter()
            .map(|p| {
                at += p.len();
                at
            })
            .collect();
        assert_eq!(cuts.len(), 3);
        assert!(gaps[0].contains(&cuts[0]), "{cuts:?}");
        assert!(gaps[1].contains(&cuts[1]), "{cuts:?}");
    }

    #[test]
    fn a_short_recording_reaches_the_model_and_comes_back_untouched() {
        let audio = speech(SAMPLE_RATE / 2);
        let mut seen = Vec::new();
        let out = transcribe(&audio, |piece| {
            seen.push(piece.to_vec());
            Ok(("  as it is \n".to_string(), Some("en".to_string())))
        })
        .unwrap();
        assert_eq!(seen, vec![audio.clone()]);
        assert_eq!(out, ("  as it is \n".to_string(), Some("en".to_string())));
    }

    #[test]
    fn a_short_last_piece_is_padded_with_silence() {
        let audio = speech(secs(15) + 1);
        let mut seen = Vec::new();
        // The cut goes in the quiet tail, leaving well under a second.
        let mut quiet_end = audio.clone();
        quiet_end[secs(15) - SAMPLE_RATE / 5..].fill(0.0);
        transcribe(&quiet_end, |piece| {
            seen.push(piece.to_vec());
            Ok((String::new(), None))
        })
        .unwrap();
        assert_eq!(seen.len(), 2);
        let tail = quiet_end.len() - seen[0].len();
        assert!(tail < MIN_SAMPLES);
        assert_eq!(seen[1].len(), MIN_SAMPLES);
        assert!(seen[1][tail..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn pieces_join_by_script_and_empty_ones_leave_no_gap() {
        let audio = speech(secs(40));
        let count = split(&audio).len();
        assert_eq!(count, 4);
        assert_eq!(
            joined(&audio, &[" One. ", "", "Two", "three."]),
            "One. Two three."
        );
        assert_eq!(
            joined(&audio, &["今天。", " ", "明天", "後天。"]),
            "今天。明天後天。"
        );
        assert_eq!(joined(&audio, &["", "", "", ""]), "");
    }

    #[test]
    fn language_comes_from_the_first_piece() {
        let mut languages = ["zh", "en", "ja"].into_iter();
        let (_, language) = transcribe(&speech(secs(31)), |_| {
            Ok((
                "x".to_string(),
                Some(languages.next().unwrap_or("ko").into()),
            ))
        })
        .unwrap();
        assert_eq!(language.as_deref(), Some("zh"));
    }

    #[test]
    fn one_failed_piece_fails_the_whole_recording() {
        let mut calls = 0;
        let out = transcribe(&speech(secs(60)), |_| {
            calls += 1;
            if calls == 2 {
                anyhow::bail!("decode failed");
            }
            Ok(("text".to_string(), None))
        });
        assert!(out.is_err());
        assert_eq!(calls, 2);
    }
}
