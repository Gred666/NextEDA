//! Looking for a quoted passage in the text a PDF page yields. Shared by the host, which checks
//! what evidence quotes from a datasheet, and the datasheet plugin.

/// Whether a page has a quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    Yes,
    /// Only as part of a longer word or number: `3` in `36 V`, `40 °C` in `-40 °C`.
    CutShort,
    No,
}

/// The same passage comes out of a PDF, or is typed again, with other spaces, dashes, quotation
/// marks, ligatures, full-width forms and one of two code points for ohm, micro and degree. None of
/// that changes what it says. Case does: `mV` is not `MV`.
fn fold(c: char) -> ([char; 3], usize) {
    let one = |c| ([c, '\0', '\0'], 1);
    match c {
        c if c.is_whitespace() => one(' '),
        '\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' => (['\0'; 3], 0),
        '\u{2010}'..='\u{2015}' | '\u{2212}' => one('-'),
        '\u{2018}' | '\u{2019}' => one('\''),
        '\u{201c}' | '\u{201d}' => one('"'),
        '\u{2026}' => (['.', '.', '.'], 3),
        '\u{fb00}' => (['f', 'f', '\0'], 2),
        '\u{fb01}' => (['f', 'i', '\0'], 2),
        '\u{fb02}' => (['f', 'l', '\0'], 2),
        '\u{fb03}' => (['f', 'f', 'i'], 3),
        '\u{fb04}' => (['f', 'f', 'l'], 3),
        '\u{b5}' => one('\u{3bc}'),
        '\u{2126}' => one('\u{3a9}'),
        '\u{ba}' | '\u{2da}' => one('\u{b0}'),
        '\u{ff01}'..='\u{ff5e}' => one(char::from_u32(c as u32 - 0xfee0).unwrap_or(c)),
        c => one(c),
    }
}

/// A character a PDF gives when it does not say which one it really is: the replacement character,
/// private-use code points, stray controls.
pub fn is_unreadable(c: char) -> bool {
    matches!(
        c,
        '\u{fffd}'..='\u{ffff}'
            | '\u{e000}'..='\u{f8ff}'
            | '\u{f0000}'..='\u{ffffd}'
            | '\u{100000}'..='\u{10fffd}'
    ) || (c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
}

/// Every character but white space, and whether white space stood before it.
fn letters(text: &str) -> Vec<(char, bool)> {
    let mut out = Vec::with_capacity(text.len());
    let mut gap = true;
    for c in text.chars() {
        let (folded, len) = fold(c);
        for &c in &folded[..len] {
            if c == ' ' {
                gap = true;
            } else {
                out.push((c, gap));
                gap = false;
            }
        }
    }
    out
}

/// `text` with those differences and all white space gone.
pub fn squash(text: &str) -> String {
    letters(text).into_iter().map(|(c, _)| c).collect()
}

/// Looks for `quote` in the text of one page. White space, line breaks included, does not count.
pub fn find(page: &str, quote: &str) -> Match {
    let page = letters(page);
    let quote: Vec<char> = letters(quote).into_iter().map(|(c, _)| c).collect();
    if quote.is_empty() {
        return Match::No;
    }
    let mut found = Match::No;
    for at in 0..(page.len() + 1).saturating_sub(quote.len()) {
        let end = at + quote.len();
        if page[at..end].iter().map(|(c, _)| c).ne(&quote) {
            continue;
        }
        if !cut_before(&page, at) && !cut_after(&page, end) {
            return Match::Yes;
        }
        found = Match::CutShort;
    }
    found
}

/// Part of a Latin word, a number or its unit. Chinese has no spaces, so there is no telling.
fn wordy(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '\u{3bc}'
}

/// `3.6` and `36,5`: the point between two digits is part of the number.
fn point(c: char) -> bool {
    matches!(c, '.' | ',')
}

/// Whether the passage starting at `at` leaves out the start of its first word or number.
fn cut_before(page: &[(char, bool)], at: usize) -> bool {
    let glued = |back: usize| {
        let i = at.checked_sub(back).filter(|_| !page[at + 1 - back].1)?;
        Some(page[i].0)
    };
    let first = page[at].0;
    let Some(before) = glued(1) else { return false };
    let number = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    (wordy(first) && (wordy(before) || before == '-'))
        || (first.is_ascii_digit() && point(before) && number(glued(2)))
        || (point(first) && before.is_ascii_digit() && number(page.get(at + 1).map(|p| p.0)))
}

/// Whether the passage ending before `end` leaves out the rest of its last word or number.
fn cut_after(page: &[(char, bool)], end: usize) -> bool {
    let glued = |i: usize| page.get(i).filter(|(_, gap)| !gap).map(|(c, _)| *c);
    let last = page[end - 1].0;
    let Some(next) = glued(end) else { return false };
    let number = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    (wordy(last) && wordy(next))
        || (last.is_ascii_digit() && point(next) && number(glued(end + 1)))
        || (point(last) && next.is_ascii_digit() && number(end.checked_sub(2).map(|i| page[i].0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "Supply voltage VDD 1.08 3.3 3.6 V\nOperating temperature –40 125 °C\n\
        I2C fast mode plus is not supported on this\ndevice; the ﬁlter needs 10 μA and 4.7 kΩ.\n\
        Leakage 36,5 nA 工作电压 2.0~3.6V";

    #[test]
    fn a_passage_is_found_however_it_is_spaced_or_typed() {
        for quote in [
            "Supply voltage VDD 1.08 3.3 3.6 V",
            "VDD  1.08   3.3 3.6V",
            "temperature -40 125 °C",
            "temperature − 40 125 ºC",
            "not supported on this device",
            "the filter needs 10 µA and 4.7 kΩ",
            "工作电压2.0～3.6V",
            "Leakage 36,5 nA",
            "voltage VDD 1.08",
        ] {
            assert_eq!(find(PAGE, quote), Match::Yes, "{quote}");
        }
        assert_eq!(find("ends 3.6 V.", "ends 3.6"), Match::Yes);
        assert_eq!(find("up to 3.6.", "up to 3.6"), Match::Yes);
    }

    #[test]
    fn a_passage_the_page_does_not_have_is_not_found() {
        for quote in [
            "Supply voltage VDD 1.08 3.3 5.5 V",
            "the filter needs 10 mA",
            "Supply Voltage VDD",
            "Supply voltage … 3.6 V",
            "supported on this device; the filter needs 10 mA",
            "",
            " \n",
        ] {
            assert_eq!(find(PAGE, quote), Match::No, "{quote}");
        }
        assert_eq!(find("short", "a much longer quote"), Match::No);
        assert_eq!(find("", "x"), Match::No);
    }

    #[test]
    fn a_superscript_is_not_read_as_a_digit() {
        // Folding all of Unicode's equivalents (NFKC) would turn 10² into 102.
        assert_eq!(find("Resistance up to 10² Ω", "up to 102 Ω"), Match::No);
    }

    #[test]
    fn a_number_or_word_cut_short_does_not_count() {
        for quote in [
            "Supply voltage VDD 1.0",
            "Supply voltage VDD 1",
            "Supply voltage VDD 1.",
            ".08 3.3 3.6 V",
            "40 125 °C",
            "08 3.3 3.6 V",
            "upply voltage",
            "Leakage 36",
            "filter needs 10 μ",
        ] {
            assert_eq!(find(PAGE, quote), Match::CutShort, "{quote}");
        }
        // Cut short in one place, whole in another.
        assert_eq!(find("VDD 36 V, VDD 3", "VDD 3"), Match::Yes);
        assert_eq!(
            find("non-conductive glue", "conductive glue"),
            Match::CutShort
        );
    }
}
