//! Text written from right to left (Arabic, Hebrew). For PDFs: PDFium puts the characters it
//! is given next to each other from left to right and does not join letters. So each line gets
//! the joined letter forms and the order in which they stand on the page here.
use std::ops::Range;
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

pub(super) fn from_right(c: char) -> bool {
    matches!(bidi_class(c), BidiClass::R | BidiClass::AL)
}

/// Whether a text has letters that are written from right to left.
pub(super) fn contains(text: &str) -> bool {
    text.chars().any(from_right)
}

/// Whether most letters of a text are written from right to left.
pub(super) fn starts_right(text: &str) -> bool {
    let letters = text.chars().filter(|c| c.is_alphabetic());
    let (right, left): (Vec<char>, Vec<char>) = letters.partition(|&c| from_right(c));
    right.len() > left.len()
}

/// The first joined form of an Arabic letter in Unicode, and how many it has: on its own and
/// at the end of a word, for most letters also at the start and in the middle.
fn forms(letter: char) -> Option<(u32, u32)> {
    const LETTERS: &str = "ءآأؤإئابةتثجحخدذرزسشصضطظعغفقكلمنهوىي";
    let count = |c: char| match c {
        'ء' => 1,
        _ if "آأؤإاةدذرزوىژ".contains(c) => 2,
        _ => 4,
    };
    let first = match letter {
        // Letters of other languages, which names can have.
        'پ' => 0xfb56,
        'ڤ' => 0xfb6a,
        'چ' => 0xfb7a,
        'ژ' => 0xfb8a,
        'ک' => 0xfb8e,
        'گ' => 0xfb92,
        'ی' => 0xfbfc,
        _ => {
            let before = &LETTERS[..LETTERS.find(letter)?];
            0xfe80 + before.chars().map(count).sum::<u32>()
        }
    };
    Some((first, count(letter)))
}

/// The plain letters of a character that a PDF has: none for a vowel mark, two for the sign
/// "lam and alef".
pub(super) fn letters(c: char) -> Vec<char> {
    let mark = matches!(c, '\u{591}'..='\u{5c7}' | '\u{610}'..='\u{61a}' | '\u{64b}'..='\u{65f}'
        | '\u{670}' | '\u{6d6}'..='\u{6ed}');
    if mark && bidi_class(c) == BidiClass::NSM {
        return Vec::new();
    }
    let code = c as u32;
    if let 0xfef5..=0xfefc = code {
        return ['ل']
            .into_iter()
            .chain("آأإا".chars().nth((code as usize - 0xfef5) / 2))
            .collect();
    }
    let form = |letter: &char| {
        forms(*letter).is_some_and(|(first, count)| (first..first + count).contains(&code))
    };
    let joined = (0xfb50..=0xfeff).contains(&code);
    let letter = (0x621..=0x6cc)
        .filter_map(char::from_u32)
        .find(|l| joined && form(l));
    vec![letter.unwrap_or(c)]
}

/// A text of a PDF, whose characters stand from left to right, in the order of reading.
/// `right`: the text around it is written from right to left.
pub(super) fn read(shown: &str, right: bool) -> String {
    if !contains(shown) {
        return shown.to_owned();
    }
    // What brings a text into the order of the page also brings it back.
    let info = BidiInfo::new(
        shown,
        Level::new((right || starts_right(shown)).into()).ok(),
    );
    let characters: Vec<(usize, char)> = shown.char_indices().collect();
    let levels: Vec<Level> = characters.iter().map(|&(at, _)| info.levels[at]).collect();
    let order = BidiInfo::reorder_visual(&levels);
    order.into_iter().map(|n| characters[n].1).collect()
}

/// PDFs name the brackets on a page with Arabic text by their look or by their meaning. So the letters
/// beside a bracket tell whether it opens or closes, and if they do not, the one before it.
pub(super) fn paired(text: &str) -> String {
    let mut characters: Vec<char> = text.chars().collect();
    for (open, close) in [('(', ')'), ('[', ']'), ('«', '»')] {
        let mut inside = false;
        for n in 0..characters.len() {
            if ![open, close].contains(&characters[n]) {
                continue;
            }
            let word = |n: Option<usize>| {
                n.and_then(|n| characters.get(n))
                    .is_some_and(|c| c.is_alphanumeric())
            };
            inside = match (word(n.checked_sub(1)), word(Some(n + 1))) {
                (false, true) => true,
                (true, false) => false,
                _ => !inside,
            };
            characters[n] = if inside { open } else { close };
        }
    }
    characters.into_iter().collect()
}

/// The characters to write, in reading order, each with its place in the text. Vowel marks
/// are left out: Arabic is normally written without them, and their place above a letter
/// is only known to a layout engine.
fn joined(text: &str) -> Vec<(usize, char)> {
    const LINE: char = '\u{640}'; // Lengthens the connection of two letters.
    let hidden = |c: char| {
        matches!(c, '\u{64b}'..='\u{65f}' | '\u{670}' | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let after = |c: char| c == LINE || forms(c).is_some_and(|(_, count)| count == 4);
    let before = |c: char| c == LINE || forms(c).is_some_and(|(_, count)| count >= 2);
    let mut out = Vec::new();
    // Whether the previous letter reaches over to this one.
    let mut open = false;
    // The non-joiner separates two letters, so it counts as a neighbor.
    let mut letters = text
        .char_indices()
        .filter(|&(_, c)| c == '\u{200c}' || !hidden(c))
        .peekable();
    while let Some((at, c)) = letters.next() {
        if c == '\u{200c}' || c.is_whitespace() {
            open = false;
            if c.is_whitespace() && out.last().is_none_or(|last: &(usize, char)| last.1 != ' ') {
                out.push((at, ' '));
            }
            continue;
        }
        let next = letters.peek().map(|&(_, c)| c);
        // Lam and alef are always one sign.
        let both = (c == 'ل').then(|| "آأإا".chars().position(|alef| Some(alef) == next));
        if let Some(alef) = both.flatten() {
            letters.next();
            let sign = 0xfef5 + 2 * alef as u32 + u32::from(open);
            out.extend(char::from_u32(sign).map(|sign| (at, sign)));
            open = false;
            continue;
        }
        let joins = after(c) && next.is_some_and(before);
        let shown = match forms(c) {
            // On its own it is the letter itself.
            Some((first, count)) if count > 1 && (open || joins) => {
                let form = match (open, joins) {
                    (_, false) => 1,
                    (false, true) => 2,
                    (true, true) => 3,
                };
                char::from_u32(first + form).unwrap_or(c)
            }
            _ => c,
        };
        out.push((at, shown));
        open = joins;
    }
    out
}

/// The characters to write for a text, in reading order.
pub(super) fn written(text: &str) -> String {
    if !contains(text) {
        return text.to_owned();
    }
    joined(text).into_iter().map(|(_, c)| c).collect()
}

/// A bracket opens to the other side in text from right to left.
fn mirrored(c: char) -> char {
    const PAIRS: &str = "()[]{}<>«»‹›≤≥";
    match PAIRS.chars().position(|pair| pair == c) {
        Some(n) => PAIRS.chars().nth(n ^ 1).unwrap_or(c),
        None => c,
    }
}

pub(super) struct Text {
    characters: Vec<(usize, char)>,
    /// Odd for characters written from right to left. Numbers and Latin words within
    /// such text keep their own direction.
    levels: Vec<Level>,
}

impl Text {
    /// `right`: the paragraph is written from right to left.
    pub(super) fn new(text: &str, right: bool) -> Self {
        let info = BidiInfo::new(text, Level::new(right.into()).ok());
        let characters = joined(text);
        let levels = characters.iter().map(|&(at, _)| info.levels[at]).collect();
        Self { characters, levels }
    }

    /// The whole text as it stands from left to right on one line.
    pub(super) fn shown(&self) -> String {
        let line = self.line(0..usize::MAX);
        line.into_iter().map(|(_, c)| c).collect()
    }

    /// The characters of a line as they stand from left to right, each with its place in
    /// the text.
    pub(super) fn line(&self, range: Range<usize>) -> Vec<(usize, char)> {
        let start = self.characters.partition_point(|c| c.0 < range.start);
        let end = self.characters.partition_point(|c| c.0 < range.end);
        let (line, levels) = (&self.characters[start..end], &self.levels[start..end]);
        BidiInfo::reorder_visual(levels)
            .into_iter()
            .map(|n| match (line[n], levels[n].is_rtl()) {
                ((at, c), true) => (at, mirrored(c)),
                (character, false) => character,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str, right: bool) -> String {
        let line = Text::new(text, right).line(0..text.len());
        line.into_iter().map(|(_, c)| c).collect()
    }

    #[test]
    fn arabic_letters_are_joined() {
        // The names in Unicode give the form of each letter.
        assert_eq!(written("بيت"), "\u{fe91}\u{fef4}\u{fe96}");
        // Alef and dal do not reach over to the next letter.
        assert_eq!(written("دار"), "دار");
        assert_eq!(written("ي"), "ي");
        assert_eq!(written("نهاية"), "\u{fee7}\u{feec}\u{fe8e}\u{fef3}\u{fe94}");
        // Lam and alef are one sign, on its own and after a letter.
        assert_eq!(written("لا"), "\u{fefb}");
        assert_eq!(written("سلام"), "\u{feb3}\u{fefc}م");
        assert_eq!(
            written("الأول"),
            "ا\u{fef7}\u{fedd}".replace('\u{fedd}', "ول")
        );
        // Vowel marks and direction marks do not separate letters; a non-joiner does.
        assert_eq!(written("بَيْتٌ\u{200f}"), written("بيت"));
        assert_eq!(written("بي\u{200c}ت"), "\u{fe91}\u{fef2}ت");
        assert_eq!(written("پژ"), "\u{fb58}\u{fb8b}");
        assert_eq!(written("في \n برلين"), written("في برلين"));
        assert_eq!(written("Berlin 1949 (a)"), "Berlin 1949 (a)");
    }

    #[test]
    fn a_shown_text_is_read_back() {
        for text in [
            "بيت الأول",
            "نهاية 1949 في Berlin Mitte",
            "عام 83.2 سلام",
            "Berlin 1",
        ] {
            let shown = shown(text, true);
            // The signs of a page from left to right: alef, then lam.
            let plain = shown.chars().flat_map(|c| letters(c).into_iter().rev());
            assert_eq!(read(&plain.collect::<String>(), true), text);
        }
        assert!(letters('\u{64e}').is_empty());
        assert_eq!(paired("ا )ب( ج 1) د"), "ا (ب) ج 1) د");
        assert_eq!(paired("ا )ب( [ج[ د"), "ا (ب) [ج] د");
        assert_eq!(paired("a) b)"), "a) b)");
        // The numbers of a list close, however many there are.
        assert_eq!(paired("ا 1) ب 2) ج"), "ا 1) ب 2) ج");
        assert_eq!(paired("ا 1( ب، و )3( ج"), "ا 1) ب، و (3) ج");
        assert_eq!(paired("ا[12[]13[ )25%( ب"), "ا[12][13] (25%) ب");
        assert_eq!(paired("ا ))ب( ج( د"), "ا ((ب) ج) د");
    }

    #[test]
    fn lines_have_the_order_of_the_page() {
        // Hebrew has no joined forms, so the order is easy to see.
        assert_eq!(shown("אבג 1949 דה", true), "הד 1949 גבא");
        assert_eq!(shown("אב (Berlin Mitte) ג.", true), ".ג (Berlin Mitte) בא");
        assert_eq!(shown("אב 83.2 [3] «ג»", true), "«ג» [3] 83.2 בא");
        // A name in a Latin sentence.
        assert_eq!(shown("Jerusalem (אבג) ist", false), "Jerusalem (גבא) ist");
        assert_eq!(shown("Nur Latein (1)", false), "Nur Latein (1)");
    }

    #[test]
    fn a_line_is_ordered_on_its_own() {
        let text = "אב Berlin גד Mitte";
        let at = text.find('ג').unwrap();
        let line = |range| -> String {
            let line = Text::new(text, true).line(range);
            line.into_iter().map(|(_, c)| c).collect()
        };
        assert_eq!(line(0..at - 1), "Berlin בא");
        assert_eq!(line(at..text.len()), "Mitte דג");
        let places = Text::new(text, true).line(at..text.len());
        assert!(places.iter().all(|&(at, _)| text.is_char_boundary(at)));
    }

    #[test]
    fn the_direction_of_a_paragraph_is_that_of_most_letters() {
        assert!(starts_right("Berlin هي عاصمة ألمانيا"));
        assert!(!starts_right("Der Name ألمانيا ist arabisch"));
        assert!(!starts_right("1949") && !contains("1949 – Berlin"));
        assert!(contains("Der Name ألمانيا"));
    }
}
