//! Deterministic Chinese layer: the part of the pipeline that must not depend
//! on an LLM "remembering" the rules.
//!
//! 1. Simplified → Traditional (Taiwan phrases) with OpenCC `s2twp`, gated so
//!    text that is already Traditional is left alone.
//! 2. Full-width punctuation inside Chinese sentences (，。？！：；), keeping
//!    decimals, times and URLs intact.
//! 3. A half-width space between CJK and Latin/digits (pangu style).
//!
//! Runs on every result: on the LLM output when there is one, on the raw
//! transcription when the LLM is off, failed or timed out.

use ferrous_opencc::{config::BuiltinConfig, OpenCC};
use std::sync::OnceLock;

static S2T: OnceLock<Option<OpenCC>> = OnceLock::new();
static S2TWP: OnceLock<Option<OpenCC>> = OnceLock::new();

fn converter(
    cfg: BuiltinConfig,
    cell: &'static OnceLock<Option<OpenCC>>,
) -> Option<&'static OpenCC> {
    cell.get_or_init(|| OpenCC::from_config(cfg).ok()).as_ref()
}

/// Characters that OpenCC treats as Simplified but that are also ordinary
/// Traditional characters in Taiwan usage. They must not, on their own, trigger
/// a conversion pass (台北, 著名, 什麼, 後面, 裡面 are all fine as written).
const AMBIGUOUS: &[char] = &[
    '台', '着', '么', '云', '后', '干', '发', '里', '余', '系', '面', '志', '丑', '斗', '谷', '松',
    '几', '只', '向', '借', '冲', '准', '复', '并', '布', '才', '采', '范', '丰', '合', '回', '伙',
    '姜', '据', '卷', '克', '困', '夸', '累', '了', '蒙', '千', '秋', '曲', '舍', '胜', '术', '叹',
    '坛', '体', '同', '涂', '团', '万', '为', '咸', '叶', '佣', '游', '于', '郁', '愿', '岳', '征',
    '症', '制', '致', '钟', '周', '朱', '筑', '兹', '总', '钻', '划', '划', '签', '吁', '咽', '弦',
];

/// True when `text` contains a character that is unambiguously Simplified.
pub fn has_simplified(text: &str) -> bool {
    let Some(s2t) = converter(BuiltinConfig::S2t, &S2T) else {
        return false;
    };
    text.chars()
        .filter(|c| is_cjk(*c) && !AMBIGUOUS.contains(c))
        .any(|c| {
            let mut buf = [0u8; 4];
            let s: &str = c.encode_utf8(&mut buf);
            s2t.convert(s) != s
        })
}

/// Simplified → Traditional (Taiwan phrases). Only converts when
/// [`has_simplified`] says there is something to convert.
pub fn to_traditional(text: &str) -> String {
    if !has_simplified(text) {
        return text.to_string();
    }
    match converter(BuiltinConfig::S2twp, &S2TWP) {
        Some(c) => c.convert(text),
        None => text.to_string(),
    }
}

pub fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF
            | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

fn is_fullwidth_punct(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '？'
            | '！'
            | '：'
            | '；'
            | '、'
            | '（'
            | '）'
            | '「'
            | '」'
            | '『'
            | '』'
            | '《'
            | '》'
            | '〈'
            | '〉'
            | '【'
            | '】'
            | '…'
            | '—'
    )
}

/// Latin-side characters for spacing purposes: ASCII letters/digits plus the
/// symbols that commonly glue to them (10%, $5, #tag, @name, C++).
fn is_latin_side(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '%' | '$' | '#' | '@' | '+' | '&' | '=')
}

/// Convert ASCII punctuation to full-width inside Chinese sentences.
pub fn fullwidth_punct(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    // Whether the current sentence (since the last terminator) contains CJK.
    let mut sentence_has_cjk = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let prev = out.chars().rev().find(|p| !p.is_whitespace());
        let next = chars.get(i + 1).copied();
        let prev_cjk = prev.is_some_and(|p| is_cjk(p) || is_fullwidth_punct(p));
        let next_alnum = next.is_some_and(|n| n.is_ascii_alphanumeric());
        let prev_alnum = prev.is_some_and(|p| p.is_ascii_alphanumeric());

        if is_cjk(c) {
            sentence_has_cjk = true;
        }

        let replacement = match c {
            ',' if !(prev_alnum && next_alnum) && (prev_cjk || sentence_has_cjk) => Some('，'),
            ';' if prev_cjk || sentence_has_cjk => Some('；'),
            '?' if prev_cjk || sentence_has_cjk => Some('？'),
            '!' if prev_cjk || sentence_has_cjk => Some('！'),
            // 3:30 stays; 「注意:」 and 「注意: 以下」 become full-width.
            ':' if prev_cjk && !next_alnum => Some('：'),
            // 3.5 and example.com stay; a sentence-final period in a Chinese
            // sentence becomes 。 even after a Latin word (…了 code.).
            '.' if !(prev_alnum && next_alnum)
                && (prev_cjk || (sentence_has_cjk && !next_alnum)) =>
            {
                Some('。')
            }
            _ => None,
        };

        match replacement {
            Some(fw) => {
                // No spaces around full-width punctuation.
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(fw);
                while matches!(chars.get(i + 1), Some(' ')) {
                    i += 1;
                }
                if matches!(fw, '。' | '？' | '！' | '；') {
                    sentence_has_cjk = false;
                }
            }
            None if is_fullwidth_punct(c) => {
                // Existing full-width punctuation: also no spaces around it.
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(c);
                while matches!(chars.get(i + 1), Some(' ')) {
                    i += 1;
                }
                if matches!(c, '。' | '？' | '！' | '；') {
                    sentence_has_cjk = false;
                }
            }
            None => {
                if c == '\n' {
                    sentence_has_cjk = false;
                }
                out.push(c);
            }
        }
        i += 1;
    }
    out
}

/// Insert one half-width space between CJK and Latin/digits (both directions).
pub fn pangu_spacing(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut prev: Option<char> = None;
    for c in text.chars() {
        if let Some(p) = prev {
            let boundary = (is_cjk(p) && is_latin_side(c)) || (is_latin_side(p) && is_cjk(c));
            if boundary {
                out.push(' ');
            }
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for c in text.chars() {
        if c == ' ' {
            if !last_space {
                out.push(c);
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim().to_string()
}

fn is_kana(c: char) -> bool {
    super::japanese::is_hiragana(c)
        || matches!(
            c as u32,
            0x30A1..=0x30FA | 0x30FD..=0x30FF | 0xFF66..=0xFF6F | 0xFF71..=0xFF9D
        )
}

/// Characters Japanese writes without spaces between them: kana, kanji and
/// CJK punctuation. Not Hangul, and not the dash, which Latin text uses too.
/// Long vowel marks are join boundaries but not evidence of Japanese on their
/// own: a model number like `ABｰ123` can contain one.
fn is_unspaced(c: char) -> bool {
    is_kana(c)
        || is_han(c)
        || (is_fullwidth_punct(c) && c != '—')
        || matches!(c, 'ー' | 'ｰ' | '・' | '々' | '〆' | '〇')
}

/// Remove ASCII spaces inside Japanese fragments at the paste and tray-copy
/// boundaries. SenseVoice can insert them even in short utterances.
///
/// Detect kana in the output text, after dictionary correction, rather than
/// reusing the language decision for Chinese formatting and LLM prompts. The
/// cleanup must not feed back into those steps or the saved transcript.
pub fn join_japanese(text: &str) -> String {
    if !text.chars().any(is_kana) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(' ') {
        let (before, spaces) = rest.split_at(start);
        out.push_str(before);
        rest = spaces.trim_start_matches(' ');
        let joins = out.chars().next_back().is_some_and(is_unspaced)
            && rest.chars().next().is_some_and(is_unspaced);
        if !joins {
            out.push_str(&spaces[..spaces.len() - rest.len()]);
        }
    }
    out.push_str(rest);
    out
}

/// The whole deterministic layer, in order. Japanese (hiragana, or the language
/// setting `selected_language` is `ja`) is not Chinese: it keeps its kanji and
/// gets Japanese punctuation instead, see [`super::japanese`].
pub fn polish_for(text: &str, selected_language: &str) -> String {
    if super::japanese::is_japanese(text, selected_language) {
        return super::japanese::polish(text);
    }
    let t = to_traditional(text);
    let t = fullwidth_punct(&t);
    let t = pangu_spacing(&t);
    collapse_spaces(&t)
}

pub fn polish(text: &str) -> String {
    polish_for(text, "auto")
}

// ---------------------------------------------------------------------------
// Spoken fillers and stutters (Chinese only)
// ---------------------------------------------------------------------------
//
// Runs on the raw transcription only (after the dictionary, before the LLM),
// so the text is already clean when there is no network, no key, or the LLM
// runs out of time. Never on LLM output, which may keep a 嗯 on purpose.
// Text without Chinese, and Japanese text, is returned unchanged.

/// Sounds that are never words: removed wherever they stand.
const HESITATIONS: &[char] = &['嗯', '呃'];

/// Sounds that are fillers whenever they make up a whole clause on their own
/// (「啊，對」). Inside a clause they are real words (好啊). Simplified forms
/// too: this runs on the raw transcription, before OpenCC.
const SOUND_FILLERS: &[&str] = &["啊", "欸", "誒", "诶", "哦", "喔"];

/// Words that are fillers only as a whole clause with more text after it in
/// the same sentence (「那個，明天開會」). As the last clause they can be the
/// answer itself (「你要哪個？這個。」, 「是嗎？就是。」), and inside a clause
/// they are real words (那個人). Longer words first, so 就是說 is not read as
/// 就是 + 說.
const LEAD_FILLERS: &[&str] = &["就是說", "就是说", "那個", "那个", "就是", "這個", "这个"];

/// Words a speaker stumbles on: two in a row is already a stutter
/// (我我覺得, 我們我們明天). Other words need [`STUTTER_REPEATS`] repeats,
/// because doubling is ordinary Chinese (看看, 謝謝, 研究研究). Single
/// characters are only those never doubled inside a word (在 is not: 實實在在).
const STUTTER_WORDS: &[&str] = &[
    "我",
    "你",
    "他",
    "她",
    "它",
    "這",
    "这",
    "那",
    "就",
    "我們",
    "我们",
    "你們",
    "你们",
    "他們",
    "他们",
    "她們",
    "她们",
    "這個",
    "这个",
    "那個",
    "那个",
    "就是",
    "然後",
    "然后",
    "因為",
    "因为",
    "所以",
    "但是",
    "可是",
    "如果",
    "我覺得",
    "我觉得",
    "我想",
];

/// Repeats that make any other word (2 to 4 characters) a stutter.
pub const STUTTER_REPEATS: usize = 3;

/// Laughter and the like repeat on purpose.
const KEEP_REPEATED: &[char] = &['哈', '呵', '嘿', '嘻', '啦', '噢'];

/// Clause separators, kept in the output.
fn is_clause_break(c: char) -> bool {
    matches!(
        c,
        '，' | ',' | '、' | '。' | '.' | '？' | '?' | '！' | '!' | '；' | ';' | '：' | ':' | '\n'
    )
}

fn ends_sentence(c: char) -> bool {
    matches!(c, '。' | '.' | '？' | '?' | '！' | '!' | '\n')
}

/// What may stand between the repeats of a stutter: 「我，我，我覺得」.
fn is_stutter_gap(c: char) -> bool {
    matches!(c, '，' | ',' | '、' | ' ' | '…' | '-')
}

fn is_comma(c: char) -> bool {
    matches!(c, '，' | ',' | '、')
}

fn is_han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF)
}

/// Remove hesitation sounds (嗯、呃), clauses that are only a filler (那個，
/// 啊，) and stutters (我我我覺得 → 我覺得). Chinese only: text without Han
/// characters, and Japanese (hiragana, or the language setting
/// `selected_language` is `ja`, see [`super::japanese::is_japanese`]), are
/// returned as they are. Never returns empty text for non-empty input: a
/// reply that is only 「嗯」 stays 「嗯」.
pub fn strip_fillers_for(text: &str, selected_language: &str) -> String {
    if !text.chars().any(is_han) || super::japanese::is_japanese(text, selected_language) {
        return text.to_string();
    }
    let out = drop_filler_clauses(&collapse_zh_stutters(text));
    if out.trim().is_empty() {
        text.to_string()
    } else {
        out
    }
}

/// [`strip_fillers_for`] with no language setting (the text decides).
pub fn strip_fillers(text: &str) -> String {
    strip_fillers_for(text, "auto")
}

/// How many repeats of `unit` make a stutter, or `None` if it never is one.
fn stutter_threshold(unit: &[char]) -> Option<usize> {
    if !unit.iter().all(|c| is_han(*c)) || unit.iter().any(|c| HESITATIONS.contains(c)) {
        return None;
    }
    if unit.iter().all(|c| KEEP_REPEATED.contains(c)) {
        return None;
    }
    // 「我我」 is two stutters of 「我」, not a word of its own.
    if unit.len() > 1 && unit.iter().all(|c| *c == unit[0]) {
        return None;
    }
    let word: String = unit.iter().collect();
    if STUTTER_WORDS.contains(&word.as_str()) {
        return Some(2);
    }
    // A single character doubled or tripled is usually on purpose (好好好,
    // 對對對, 謝謝); only the listed words count.
    (unit.len() > 1).then_some(STUTTER_REPEATS)
}

/// Collapse a word said several times in a row, optionally with commas,
/// spaces or hesitation sounds between the repeats, to the last time it was
/// said: 「我，嗯，我覺得」 → 「我覺得」. A bare comma between two repeats is a
/// clause boundary (「我喜歡你，你呢」), so crossing one needs
/// [`STUTTER_REPEATS`] repeats: 「我，我，我覺得」 → 「我覺得」.
fn collapse_zh_stutters(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'scan: while i < chars.len() {
        for len in (1..=4).rev() {
            if i + len > chars.len() {
                continue;
            }
            let unit = &chars[i..i + len];
            let Some(threshold) = stutter_threshold(unit) else {
                continue;
            };
            // `last` = where the last repeat starts.
            let (mut count, mut last, mut j) = (1, i, i + len);
            let mut threshold = threshold;
            loop {
                let mut k = j;
                while k < chars.len()
                    && (is_stutter_gap(chars[k]) || HESITATIONS.contains(&chars[k]))
                {
                    k += 1;
                }
                if k + len <= chars.len() && chars[k..k + len] == *unit {
                    let gap = &chars[j..k];
                    if gap.iter().any(|c| is_comma(*c))
                        && !gap.iter().any(|c| HESITATIONS.contains(c))
                    {
                        threshold = threshold.max(STUTTER_REPEATS);
                    }
                    count += 1;
                    last = k;
                    j = k + len;
                } else {
                    break;
                }
            }
            if count >= threshold {
                out.extend(&chars[last..last + len]);
                i = last + len;
                continue 'scan;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Whether `clause` (hesitation sounds already removed) is only filler words
/// that may go: 「啊啊」, and 「那個那個」 when `more_follows`.
fn is_filler_clause(clause: &str, more_follows: bool) -> bool {
    let mut rest = clause.trim();
    while let Some(f) = SOUND_FILLERS
        .iter()
        .chain(LEAD_FILLERS.iter().filter(|_| more_follows))
        .find(|f| rest.starts_with(**f))
    {
        rest = rest[f.len()..].trim_start();
    }
    rest.is_empty()
}

/// Remove hesitation sounds inside every clause and drop clauses that held
/// only fillers, keeping the punctuation sensible: a dropped clause's
/// sentence end moves onto the clause before it (「我想說，嗯。」 →
/// 「我想說。」). Clauses that were empty to begin with (「……」) stay.
fn drop_filler_clauses(text: &str) -> String {
    let mut clauses: Vec<(String, Option<char>)> = Vec::new();
    let mut clause = String::new();
    for c in text.chars() {
        if is_clause_break(c) {
            clauses.push((std::mem::take(&mut clause), Some(c)));
        } else {
            clause.push(c);
        }
    }
    clauses.push((clause, None));

    let cleaned: Vec<String> = clauses
        .iter()
        .map(|(c, _)| c.chars().filter(|c| !HESITATIONS.contains(c)).collect())
        .collect();
    let more_follows = |i: usize| {
        let mut k = i;
        while matches!(clauses[k].1, Some(s) if !ends_sentence(s)) {
            k += 1;
            if !cleaned[k].trim().is_empty() {
                return true;
            }
        }
        false
    };

    let mut out = String::with_capacity(text.len());
    for (i, (raw, sep)) in clauses.iter().enumerate() {
        if !raw.trim().is_empty() && is_filler_clause(&cleaned[i], more_follows(i)) {
            if let Some(s) = sep.filter(|s| ends_sentence(*s)) {
                // Keep the sentence end: replace a trailing comma, or add it
                // when the text so far does not end a sentence.
                let kept = out.trim_end_matches(' ').len();
                out.truncate(kept);
                match out.chars().last() {
                    Some(last) if ends_sentence(last) => {}
                    Some(last) if is_clause_break(last) => {
                        out.pop();
                        out.push(s);
                    }
                    Some(_) => out.push(s),
                    None => {}
                }
            }
        } else {
            out.push_str(&cleaned[i]);
            if let Some(s) = sep {
                out.push(*s);
            }
        }
    }
    // A filler dropped at the end may leave a dangling comma; a removed sound
    // may leave two spaces.
    let trimmed = out.trim();
    let trimmed = trimmed.strip_suffix(['，', ',', '、']).unwrap_or(trimmed);
    let mut result = String::with_capacity(trimmed.len());
    for c in trimmed.trim_start().chars() {
        if !(c == ' ' && result.ends_with(' ')) {
            result.push(c);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simplified_is_converted_with_taiwan_phrases() {
        // s2twp = characters + Taiwan vocabulary (软件→軟體, 网络→網路, 鼠标→滑鼠).
        assert_eq!(polish("这个软件的网络很好"), "這個軟體的網路很好");
        assert_eq!(polish("用鼠标点一下"), "用滑鼠點一下");
    }

    #[test]
    fn traditional_text_is_left_alone() {
        for s in [
            "台北的軟體很好",
            "著名的後面裡面",
            "什麼時候",
            "我們明天開會",
        ] {
            assert!(!has_simplified(s), "{s} wrongly flagged as simplified");
            assert_eq!(polish(s), s);
        }
    }

    #[test]
    fn llm_leak_in_a_traditional_sentence_is_fixed() {
        assert_eq!(polish("我們的软件要更新"), "我們的軟體要更新");
    }

    #[test]
    fn punctuation_and_spacing_example_from_the_plan() {
        assert_eq!(
            polish("我们明天下午3:30开会,地点在Costco旁边的路易莎."),
            "我們明天下午 3:30 開會，地點在 Costco 旁邊的路易莎。"
        );
    }

    #[test]
    fn numbers_urls_and_english_sentences_are_untouched() {
        assert_eq!(
            polish("版本是3.5,網址是example.com"),
            "版本是 3.5，網址是 example.com"
        );
        assert_eq!(
            polish("Hello, world. How are you?"),
            "Hello, world. How are you?"
        );
        assert_eq!(polish("總共1,000元"), "總共 1,000 元");
    }

    #[test]
    fn chinese_sentence_ending_after_latin_word() {
        assert_eq!(polish("我今天push了code."), "我今天 push 了 code。");
        assert_eq!(polish("你用過GitHub?"), "你用過 GitHub？");
    }

    #[test]
    fn spaces_around_fullwidth_punctuation_are_removed() {
        assert_eq!(polish("好的 ， 我知道了 。"), "好的，我知道了。");
        assert_eq!(polish("iPhone很好 ,  真的"), "iPhone 很好，真的");
    }

    #[test]
    fn japanese_keeps_its_kanji() {
        // Regression: 本当 was rewritten to 本當 and 会議 to 會議 by s2twp.
        assert_eq!(polish("本当"), "本當", "kanji only is still Chinese");
        assert_eq!(polish_for("本当", "ja"), "本当");
        assert_eq!(polish_for("本當", "ja"), "本当");
        assert_eq!(polish_for("会議、本当?", "ja"), "会議、本当？");
        assert_eq!(polish("本当に会議があるの？"), "本当に会議があるの？");
        assert_eq!(
            polish("本当に会議があるの？時間は3:30です"),
            "本当に会議があるの？時間は3:30です"
        );
        assert_eq!(
            polish("この体験は実際に説明できる"),
            "この体験は実際に説明できる"
        );
        // Old forms that still arrive from the ASR or the LLM become Japanese.
        assert_eq!(polish("本當に會議で說明した"), "本当に会議で説明した");
    }

    #[test]
    fn a_katakana_loanword_does_not_make_chinese_japanese() {
        assert_eq!(
            polish("我喜欢吃ラーメン,很好吃"),
            "我喜歡吃ラーメン，很好吃"
        );
        assert_eq!(polish("我喜歡吃ラーメン"), "我喜歡吃ラーメン");
    }

    #[test]
    fn chinese_without_kana_still_goes_through_the_chinese_layer() {
        // No kana, so the Chinese path (and its spacing) is unchanged.
        assert_eq!(polish("这个会议很重要"), "這個會議很重要");
    }

    #[test]
    fn japanese_is_joined_without_spaces_between_words() {
        for (text, joined) in [
            // Regression: the owner's dictation.
            (
                "じゃあ、帰っ てからも 冷め ちゃ うね。w",
                "じゃあ、帰ってからも冷めちゃうね。w",
            ),
            // What SenseVoice returned for other short utterances.
            (
                "じゃあ 帰っ てからも 冷め ちゃ うね。",
                "じゃあ帰ってからも冷めちゃうね。",
            ),
            ("もう食べちゃっ たよ。", "もう食べちゃったよ。"),
            ("東京 タ ワー", "東京タワー"),
            ("タワ ー です", "タワーです"),
            ("ﾀﾜ ｰ ﾃｽﾄ", "ﾀﾜｰﾃｽﾄ"),
            ("時 々  「はい」 と 言う", "時々「はい」と言う"),
        ] {
            assert_eq!(join_japanese(text), joined);
        }
    }

    #[test]
    fn joining_japanese_keeps_every_other_space() {
        for text in [
            "與會人員：王小明 陳美玲",
            "機型 ABｰ123，與會人員：王小明 陳美玲",
            "機型 ABー123，與會人員：王小明 陳美玲",
            "지금 집에 가고 있어요",
            "I will be there",
            "今日は iPhone 3 台を使う",
            "東京 － 大阪に行く",
            "はい\n いいえ ",
        ] {
            assert_eq!(join_japanese(text), text);
        }
        assert_eq!(
            join_japanese("今日 は iPhone を 使う"),
            "今日は iPhone を使う"
        );
    }

    #[test]
    fn percent_and_symbols_space_like_pangu() {
        assert_eq!(polish("有10%的人用C++寫"), "有 10% 的人用 C++ 寫");
    }

    #[test]
    fn hesitation_sounds_are_removed() {
        assert_eq!(strip_fillers("嗯我想說明天開會"), "我想說明天開會");
        assert_eq!(strip_fillers("我呃覺得可以"), "我覺得可以");
        assert_eq!(
            strip_fillers("嗯，我想說，呃，明天開會。"),
            "我想說，明天開會。"
        );
        assert_eq!(strip_fillers("我想說，嗯。"), "我想說。");
        assert_eq!(strip_fillers("嗯 我想說 呃 然後"), "我想說 然後");
    }

    #[test]
    fn answers_made_of_filler_words_stay() {
        for s in [
            "你要哪個？這個。",
            "是嗎？就是。",
            "你要哪個？那個",
            "那個。",
        ] {
            assert_eq!(strip_fillers(s), s);
        }
    }

    #[test]
    fn real_words_with_e_are_not_hesitations() {
        for s in ["请确认金额是3000", "额度不够", "名额还有额外的"] {
            assert_eq!(strip_fillers(s), s);
        }
    }

    #[test]
    fn filler_words_go_only_when_they_stand_alone() {
        assert_eq!(strip_fillers("那個，明天開會"), "明天開會");
        assert_eq!(
            strip_fillers("啊，對了，就是說，下午要交"),
            "對了，下午要交"
        );
        assert_eq!(strip_fillers("那個那個，報告寫好了"), "報告寫好了");
        assert_eq!(strip_fillers("那個，我明天會到"), "我明天會到");
        assert_eq!(strip_fillers("你確定嗎？啊，好。"), "你確定嗎？好。");
        // Inside a clause they are words.
        for s in [
            "那個人很好",
            "好啊",
            "就是這個",
            "這個方案可以",
            "我們就是要做",
        ] {
            assert_eq!(strip_fillers(s), s);
        }
    }

    #[test]
    fn stutters_collapse_but_reduplication_stays() {
        assert_eq!(strip_fillers("我我我覺得可以"), "我覺得可以");
        assert_eq!(strip_fillers("我，我，我覺得可以"), "我覺得可以");
        for kept in [
            "我喜歡你，你呢",
            "我愛你，你愛我",
            "我問他，他說不行",
            "我要這個，這個很好",
            "這是我們，我們的",
        ] {
            assert_eq!(strip_fillers(kept), kept);
        }
        assert_eq!(strip_fillers("我，嗯，我覺得可以"), "我覺得可以");
        assert_eq!(strip_fillers("我們我們明天見"), "我們明天見");
        assert_eq!(strip_fillers("我我我我我我覺得"), "我覺得");
        assert_eq!(strip_fillers("報告報告報告寫好了"), "報告寫好了");
        for s in [
            "看看再說",
            "謝謝你",
            "我們研究研究",
            "好好好",
            "對對對",
            "哈哈哈哈",
            "實實在在",
            "常常常去",
        ] {
            assert_eq!(strip_fillers(s), s, "{s}");
        }
    }

    #[test]
    fn filler_rules_are_chinese_only() {
        for s in [
            "Um, I think so",
            "えーと、あの、明日",
            "あの人は嗯",
            "3.5 and 4.5",
        ] {
            assert_eq!(strip_fillers(s), s);
        }
    }

    #[test]
    fn japanese_follows_the_japanese_layer_and_katakana_alone_does_not() {
        // A katakana loanword in Chinese is still Chinese: fillers go.
        assert_eq!(strip_fillers("嗯，我喜欢吃ラーメン"), "我喜欢吃ラーメン");
        // Hiragana, or the language set to Japanese, leaves the text alone.
        assert_eq!(
            strip_fillers("嗯、本当に会議があるの"),
            "嗯、本当に会議があるの"
        );
        assert_eq!(strip_fillers_for("我我我會議", "ja"), "我我我會議");
        assert_eq!(strip_fillers_for("我我我覺得", "zh"), "我覺得");
    }

    #[test]
    fn numbers_ellipses_and_a_lone_reply_survive() {
        assert_eq!(strip_fillers("版本是3.5，時間3:30"), "版本是3.5，時間3:30");
        assert_eq!(strip_fillers("等一下……好"), "等一下……好");
        assert_eq!(strip_fillers("等一下...好"), "等一下...好");
        // Nothing but a filler: keep it rather than paste nothing.
        assert_eq!(strip_fillers("嗯"), "嗯");
        assert_eq!(strip_fillers("嗯嗯。"), "嗯嗯。");
    }

    #[test]
    fn fillers_then_polish_reads_cleanly() {
        assert_eq!(
            polish(&strip_fillers("呃我想说就是,我们明天下午3:30开会")),
            "我想說就是，我們明天下午 3:30 開會"
        );
        assert_eq!(
            polish(&strip_fillers("那个,我我我觉得可以.")),
            "我覺得可以。"
        );
    }
}
