//! Puts Arabic and Hebrew names in the order they are read. egui joins the letters and
//! turns each word around, but then places the words from left to right.

use std::ops::Range;

use unicode_bidi::{BidiClass, BidiDataSource, HardcodedBidiData, Level, ParagraphBidiInfo};
use unicode_segmentation::UnicodeSegmentation;

/// The standard Unicode rules, except for two things that matter in paths.
struct Paths;

impl BidiDataSource for Paths {
    fn bidi_class(&self, c: char) -> BidiClass {
        match c {
            // Folders stay in order from left to right, and each name is ordered on its own.
            '/' => BidiClass::L,
            // Invisible controls could make a name look like another one.
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => BidiClass::BN,
            _ => HardcodedBidiData.bidi_class(c),
        }
    }
}

fn right_to_left(c: char) -> bool {
    matches!(Paths.bidi_class(c), BidiClass::R | BidiClass::AL)
}

/// These read from left to right, but egui turns them around like letters.
fn arabic_digit(c: char) -> bool {
    Paths.bidi_class(c) == BidiClass::AN || ('\u{6F0}'..='\u{6F9}').contains(&c)
}

/// Whether egui would draw this text in the wrong order.
pub fn needed(text: &str) -> bool {
    text.chars().any(|c| right_to_left(c) || arabic_digit(c))
}

/// Breaks one paragraph into lines that fit. Each line is a list of pieces from left to right.
/// egui has to shape every piece on its own, or it would turn neighbours around together.
pub fn lines(text: &str, fits: impl Fn(&Vec<String>) -> bool) -> Vec<Vec<String>> {
    let bidi = ParagraphBidiInfo::new_with_data_source(&Paths, text, Some(Level::ltr()));
    let mut lines = Vec::new();
    let mut start = 0;
    loop {
        let rest = pieces(&bidi, start..text.len());
        if fits(&rest) {
            lines.push(rest);
            return lines;
        }
        let ends: Vec<usize> = text[start..].grapheme_indices(true).map(|(i, g)| start + i + g.len()).collect();
        let fitting = ends.partition_point(|&end| fits(&pieces(&bidi, start..end)));
        // A line takes at least one character, however narrow the window is.
        let end = start + break_after(&text[start..ends[fitting.saturating_sub(1)]]);
        lines.push(pieces(&bidi, start..end));
        if end == text.len() {
            return lines;
        }
        start = end;
    }
}

/// The best place to end a full line, with the same preferences as egui.
fn break_after(line: &str) -> usize {
    let space = |c: char| c.is_whitespace() && c != '\u{A0}';
    let last = |good: &dyn Fn(char) -> bool| line.char_indices().rfind(|&(_, c)| good(c)).map(|(i, c)| i + c.len_utf8());
    last(&space).or_else(|| last(&|c| c == '-')).or_else(|| last(&|c| c.is_ascii_punctuation())).unwrap_or(line.len())
}

fn pieces(bidi: &ParagraphBidiInfo, line: Range<usize>) -> Vec<String> {
    let mut pieces = Vec::new();
    if line.is_empty() {
        return pieces;
    }
    let (levels, runs) = bidi.visual_runs(line);
    for run in runs {
        let rtl = levels[run.start].is_rtl();
        let first = pieces.len();
        let mut joins = false;
        for g in bidi.text[run].graphemes(true) {
            // Words stay whole, because egui turns them around itself. Everything between them it does not.
            let whole = if rtl { g.starts_with(right_to_left) } else { !g.starts_with(arabic_digit) };
            match pieces.last_mut() {
                Some(piece) if whole && joins => *piece += g,
                _ => pieces.push(if rtl { mirrored(g) } else { g }.to_string()),
            }
            joins = whole;
        }
        if rtl {
            pieces[first..].reverse();
        }
    }
    pieces
}

/// An opening bracket faces the other way in right-to-left text.
fn mirrored(g: &str) -> &str {
    const PAIRS: &[(&str, &str)] = &[("(", ")"), ("[", "]"), ("{", "}"), ("<", ">"), ("«", "»"), ("‹", "›")];
    PAIRS.iter().find_map(|&(a, b)| if g == a { Some(b) } else { (g == b).then_some(a) }).unwrap_or(g)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_line(text: &str) -> Vec<String> {
        let mut lines = lines(text, |_| true);
        assert_eq!(lines.len(), 1);
        lines.remove(0)
    }

    fn wrapped(text: &str, width: usize) -> Vec<String> {
        lines(text, |line| line.concat().chars().count() <= width).iter().map(|l| l.concat()).collect()
    }

    #[test]
    fn the_first_arabic_word_is_on_the_right() {
        assert_eq!(one_line("لا إله"), ["إله", " ", "لا"]);
        assert_eq!(one_line("تقرير المبيعات.pdf"), ["المبيعات", " ", "تقرير", ".pdf"]);
    }

    #[test]
    fn folders_stay_in_order_and_each_name_is_ordered_on_its_own() {
        assert_eq!(
            one_line("/home/me/التنزيلات/فاتورة رقم 55.pdf"),
            ["/home/me/", "التنزيلات", "/", "55", " ", "رقم", " ", "فاتورة", ".pdf"]
        );
    }

    #[test]
    fn brackets_still_enclose_their_text() {
        assert_eq!(one_line("تقرير المبيعات 2024 (1).pdf").concat(), "(1) 2024 المبيعات تقرير.pdf");
        assert_eq!(one_line("تقرير (نسخة أخيرة).pdf").concat(), "(أخيرة نسخة) تقرير.pdf");
    }

    #[test]
    fn arabic_and_persian_digits_are_not_turned_around() {
        assert_eq!(one_line("/صور/٢٠٢٤/۱۲"), ["/", "صور", "/", "٢", "٠", "٢", "٤", "/", "۱", "۲"]);
        assert_eq!(one_line("عدد ٤٥ صورة"), ["صورة", " ", "٤", "٥", " ", "عدد"]);
    }

    #[test]
    fn hebrew_works_and_vowel_marks_stay_on_their_letters() {
        assert_eq!(one_line("שלום עולם"), ["עולם", " ", "שלום"]);
        assert_eq!(one_line("كِتَابٌ جَدِيد"), ["جَدِيد", " ", "كِتَابٌ"]);
        assert_eq!(one_line("می‌خواهم 👍🏽 خوب"), ["خوب", " ", "👍🏽", " ", "می‌خواهم"]);
    }

    #[test]
    fn latin_text_is_left_alone() {
        for text in ["", "/home/me/.config/app/settings (1).json", "Größe, 日本語 [2] «x»", "a\u{202E}gpj.exe"] {
            assert!(!needed(text));
            assert_eq!(one_line(text).concat(), text);
        }
    }

    #[test]
    fn invisible_controls_cannot_rearrange_a_name() {
        assert_eq!(one_line("صور/a\u{202E}gpj.exe").concat(), "صور/a\u{202E}gpj.exe");
    }

    #[test]
    fn a_wrapped_name_starts_on_the_first_line() {
        assert_eq!(wrapped("/me/ملخص تقرير المبيعات الشهرية.pdf", 16), ["/me/تقرير ملخص ", "المبيعات ", "الشهرية.pdf"]);
    }

    #[test]
    fn lines_break_at_the_same_characters_as_in_egui() {
        assert_eq!(wrapped("/صور/a-b/cdef", 9), ["/صور/a-", "b/cdef"]);
        assert_eq!(wrapped("/صور/ab/cdef", 9), ["/صور/ab/", "cdef"]);
        assert_eq!(wrapped("المبيعات", 3), ["الم", "بيع", "ات"]);
        assert_eq!(wrapped("صور", 0), ["ص", "و", "ر"]);
    }
}
