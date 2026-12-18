//! Japanese utterances: kept out of the Taiwan-Traditional Chinese layer.
//!
//! [`super::zh_post::polish`] forces Simplified → Traditional, Chinese
//! punctuation and pangu spacing. Run on Japanese that turns 本当 into 本當 and
//! 会議 into 會議. So Japanese takes the path here instead:
//!
//! 1. Traditional-only kanji go back to the Japanese form ([`TRADITIONAL_TO_JAPANESE`]).
//! 2. Japanese punctuation (、。？！), no Chinese comma.
//!
//! The ASR does not say which language it heard (transcribe-rs drops
//! SenseVoice's language tag), so the text decides: hiragana means Japanese.
//! Katakana alone does not (a Chinese sentence with ラーメン stays Chinese), and
//! a phrase made only of kanji cannot be told apart from Chinese, so it stays on
//! the Chinese path unless the language setting is Japanese.

use super::zh_post::is_cjk;

/// Kanji whose Traditional form is not the form Japanese writes. Only for text
/// that [`is_japanese`]; Chinese is never touched. Characters that are the same
/// in both (時, 間, 本) are not listed. Rare name kanji (澤, 髙) are left out on
/// purpose: a name written in the old form is usually meant that way.
const TRADITIONAL_TO_JAPANESE: &[(char, char)] = &[
    ('當', '当'),
    ('會', '会'),
    ('實', '実'),
    ('說', '説'),
    ('體', '体'),
    ('氣', '気'),
    ('對', '対'),
    ('學', '学'),
    ('發', '発'),
    ('來', '来'),
    ('點', '点'),
    ('圖', '図'),
    ('國', '国'),
    ('變', '変'),
    ('戰', '戦'),
    ('號', '号'),
    ('經', '経'),
    ('關', '関'),
    ('應', '応'),
    ('歸', '帰'),
    ('賣', '売'),
    ('讀', '読'),
    ('聽', '聴'),
    ('寫', '写'),
    ('鐵', '鉄'),
    ('錄', '録'),
    ('譯', '訳'),
    ('驗', '験'),
    ('條', '条'),
    ('觀', '観'),
    ('權', '権'),
    ('勞', '労'),
    ('營', '営'),
    ('單', '単'),
    ('嚴', '厳'),
    ('聲', '声'),
    ('壓', '圧'),
    ('舊', '旧'),
    ('價', '価'),
    ('擔', '担'),
    ('據', '拠'),
    ('歷', '歴'),
    ('歡', '歓'),
    ('殘', '残'),
    ('帶', '帯'),
    ('檢', '検'),
    ('樣', '様'),
    ('步', '歩'),
    ('眞', '真'),
    ('禮', '礼'),
    ('稱', '称'),
    ('縣', '県'),
    ('與', '与'),
    ('藝', '芸'),
    ('處', '処'),
    ('覺', '覚'),
    ('觸', '触'),
    ('讓', '譲'),
    ('賴', '頼'),
    ('邊', '辺'),
    ('醫', '医'),
    ('隨', '随'),
    ('雜', '雑'),
    ('雙', '双'),
    ('靜', '静'),
    ('顯', '顕'),
    ('數', '数'),
    ('斷', '断'),
    ('總', '総'),
    ('繼', '継'),
    ('續', '続'),
    ('證', '証'),
    ('轉', '転'),
    ('輕', '軽'),
    ('遲', '遅'),
    ('險', '険'),
    ('靈', '霊'),
    ('錢', '銭'),
    ('鹽', '塩'),
    ('黨', '党'),
    ('獨', '独'),
    ('隱', '隠'),
    ('廣', '広'),
    ('圓', '円'),
    ('畫', '画'),
];

/// Appended to the LLM prompt for Japanese input (see `add_japanese_guard`).
pub const PROMPT_GUARD: &str = "\n<japanese_input>\n<transcript> 是日文。以上要求「台灣正體中文」「不得出現簡體字」「中英之間加空格」「中文全形標點」的規則，不適用於日文：\n- 輸出維持日文（除非任務明確要求翻譯成別的語言），不要翻成中文。\n- 漢字一律用日本語的寫法（新字体），例如「本当」「会議」「説明」「体」「気」，絕對不要換成繁體中文字形（不可寫成「本當」「會議」）。\n- 標點用「、」「。」「？」「！」；日文與英文、數字之間不加空格。\n</japanese_input>\n";

pub(super) fn is_hiragana(c: char) -> bool {
    matches!(c as u32, 0x3041..=0x3096 | 0x309D..=0x309F)
}

/// True when the language setting is Japanese, or `text` contains hiragana.
/// Chinese does not use hiragana, but it borrows katakana loanwords, so
/// katakana alone is not a signal.
pub fn is_japanese(text: &str, selected_language: &str) -> bool {
    selected_language == "ja" || text.chars().any(is_hiragana)
}

/// Traditional-only kanji → the form Japanese writes (當 → 当).
pub fn to_japanese_kanji(text: &str) -> String {
    text.chars()
        .map(|c| {
            TRADITIONAL_TO_JAPANESE
                .iter()
                .find(|(from, _)| *from == c)
                .map_or(c, |(_, to)| *to)
        })
        .collect()
}

fn is_japanese_punct(c: char) -> bool {
    matches!(c, '、' | '。' | '？' | '！')
}

/// Japanese punctuation: 、。？！ and no Chinese comma. ASCII marks only change
/// next to Japanese text, so 3.5, 1,000, example.com and English phrases keep
/// theirs.
fn japanese_punct(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '.' && chars.get(i + 1) == Some(&'.') {
            while chars.get(i) == Some(&'.') {
                out.push('.');
                i += 1;
            }
            continue;
        }
        let prev = out.chars().rev().find(|p| !p.is_whitespace());
        let next = chars[i + 1..].iter().copied().find(|n| !n.is_whitespace());
        let prev_alnum = prev.is_some_and(|p| p.is_ascii_alphanumeric());
        let next_alnum = chars.get(i + 1).is_some_and(|n| n.is_ascii_alphanumeric());
        let at_boundary = prev.is_some_and(is_cjk) || next.is_some_and(is_cjk);
        let glued = prev_alnum && next_alnum;

        let replacement = match c {
            '，' => Some('、'),
            ',' if !glued && at_boundary => Some('、'),
            '.' if !glued && at_boundary => Some('。'),
            '?' if at_boundary => Some('？'),
            '!' if at_boundary => Some('！'),
            _ => None,
        };
        let punct = replacement.or(is_japanese_punct(c).then_some(c));
        match punct {
            Some(p) => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(p);
                while matches!(chars.get(i + 1), Some(' ')) {
                    i += 1;
                }
            }
            None => out.push(c),
        }
        i += 1;
    }
    out
}

/// The deterministic layer for Japanese text.
pub fn polish(text: &str) -> String {
    let t = to_japanese_kanji(text);
    let t = japanese_punct(&t);
    let mut out = String::with_capacity(t.len());
    let mut last_space = false;
    for c in t.chars() {
        if c == ' ' && last_space {
            continue;
        }
        last_space = c == ' ';
        out.push(c);
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiragana_or_the_ja_setting_means_japanese() {
        assert!(is_japanese("本当に会議があるの", "auto"));
        assert!(is_japanese("本当", "ja"));
        assert!(!is_japanese("本当", "auto"));
        assert!(!is_japanese("本當", "zh"));
        assert!(!is_japanese("カレー", "auto"));
        assert!(!is_japanese("我喜欢吃ラーメン", "auto"));
        assert!(!is_japanese("我們明天開會", "auto"));
        assert!(!is_japanese("今天 meeting 改到3:30", "auto"));
        assert!(!is_japanese("", "auto"));
    }

    #[test]
    fn traditional_forms_go_back_to_japanese_kanji() {
        assert_eq!(
            to_japanese_kanji("本當に會議で說明した"),
            "本当に会議で説明した"
        );
        assert_eq!(to_japanese_kanji("實體の氣持ち"), "実体の気持ち");
        // Same in both scripts: untouched.
        assert_eq!(to_japanese_kanji("時間と場所"), "時間と場所");
    }

    #[test]
    fn table_has_no_duplicate_or_identity_entries() {
        let mut froms: Vec<char> = TRADITIONAL_TO_JAPANESE.iter().map(|(f, _)| *f).collect();
        froms.sort();
        let len = froms.len();
        froms.dedup();
        assert_eq!(froms.len(), len, "duplicate source kanji in the table");
        for (from, to) in TRADITIONAL_TO_JAPANESE {
            assert_ne!(from, to, "identity entry {from}");
            assert!(!is_hiragana(*from) && !is_hiragana(*to));
        }
    }

    #[test]
    fn japanese_punctuation_and_no_pangu_spacing() {
        assert_eq!(
            polish("明日,会議があります.iPhoneで確認してね?"),
            "明日、会議があります。iPhoneで確認してね？"
        );
        assert_eq!(
            polish("時間は3:30です，よろしく"),
            "時間は3:30です、よろしく"
        );
        assert_eq!(polish("これは 本當 ですか !"), "これは 本当 ですか！");
    }

    #[test]
    fn english_text_under_the_ja_setting_keeps_its_punctuation() {
        use crate::atype::zh_post::polish_for;
        assert_eq!(polish_for("Is it ready?", "ja"), "Is it ready?");
        assert_eq!(polish_for("Thanks.", "ja"), "Thanks.");
        assert_eq!(
            polish_for("Wow! Great, thanks.", "ja"),
            "Wow! Great, thanks."
        );
        assert_eq!(
            polish_for("ありがとう. Thanks.", "ja"),
            "ありがとう。Thanks."
        );
    }

    #[test]
    fn a_run_of_dots_is_left_alone() {
        assert_eq!(polish("えーと...そうですね."), "えーと...そうですね。");
        assert_eq!(polish("えーと..."), "えーと...");
    }

    #[test]
    fn numbers_urls_and_english_stay() {
        assert_eq!(
            polish("バージョンは3.5で,example.comを見て"),
            "バージョンは3.5で、example.comを見て"
        );
        assert_eq!(polish("合計1,000円です"), "合計1,000円です");
        assert_eq!(
            polish("彼は Hello, world と言った"),
            "彼は Hello, world と言った"
        );
    }
}
