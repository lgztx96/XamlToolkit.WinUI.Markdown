//! UTF-16 code-unit helpers with JavaScript string semantics.
//!
//! Every index in this crate is a UTF-16 code-unit index, matching
//! `String.prototype` in the TypeScript implementation. The input may contain
//! lone surrogates because a stream can split a surrogate pair.

use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

/// Returns the code unit at `index`, or `None` past the end.
#[inline]
pub fn unit(text: &[u16], index: usize) -> Option<u16> {
    text.get(index).copied()
}

/// ECMAScript `\s`, which includes U+FEFF and excludes U+0085.
#[inline]
pub fn is_js_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x0009..=0x000D
            | 0x0020
            | 0x00A0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

/// ECMAScript line terminators used by `.`, `^` and `$`.
#[inline]
pub fn is_js_line_terminator(unit: u16) -> bool {
    matches!(unit, 0x000A | 0x000D | 0x2028 | 0x2029)
}

#[inline]
pub fn is_ascii_letter(unit: u16) -> bool {
    (b'a' as u16..=b'z' as u16).contains(&unit) || (b'A' as u16..=b'Z' as u16).contains(&unit)
}

#[inline]
pub fn is_ascii_digit(unit: u16) -> bool {
    (b'0' as u16..=b'9' as u16).contains(&unit)
}

#[inline]
pub fn is_ascii_word(unit: u16) -> bool {
    is_ascii_letter(unit) || is_ascii_digit(unit) || unit == b'_' as u16
}

#[inline]
pub fn ascii_lower(unit: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&unit) {
        unit + 32
    } else {
        unit
    }
}

/// Simple case folding of a code point to ASCII, as used by JavaScript's
/// `iu` regex flag. Only U+017F and U+212A fold to ASCII outside ASCII.
#[inline]
pub fn ascii_fold(unit: u16) -> Option<u8> {
    match unit {
        0x41..=0x5A => Some((unit as u8) + 32),
        0x61..=0x7A => Some(unit as u8),
        0x017F => Some(b's'),
        0x212A => Some(b'k'),
        _ => None,
    }
}

/// Decodes one Unicode scalar value at `index`. Lone surrogates yield `None`.
pub fn decode_char_at(text: &[u16], index: usize) -> Option<(char, usize)> {
    let first = unit(text, index)?;
    if (0xD800..=0xDBFF).contains(&first) {
        let second = unit(text, index + 1)?;
        if (0xDC00..=0xDFFF).contains(&second) {
            let code = 0x10000 + (((first as u32 - 0xD800) << 10) | (second as u32 - 0xDC00));
            return char::from_u32(code).map(|ch| (ch, 2));
        }
        return None;
    }
    if (0xDC00..=0xDFFF).contains(&first) {
        return None;
    }
    char::from_u32(first as u32).map(|ch| (ch, 1))
}

/// A JavaScript "character" for flanking: a scalar value when the code unit
/// sequence is valid, otherwise an opaque one/two-unit slice.
#[derive(Clone, Copy, Debug)]
pub struct CharRef<'a> {
    pub units: &'a [u16],
    pub value: Option<char>,
}

impl CharRef<'_> {
    #[inline]
    pub fn is_whitespace(self) -> bool {
        self.units
            .first()
            .is_some_and(|unit| is_js_whitespace(*unit))
    }

    #[inline]
    pub fn is_punctuation_or_symbol(self) -> bool {
        self.value.is_some_and(is_punctuation_or_symbol)
    }

    #[inline]
    pub fn is_letter_or_number(self) -> bool {
        self.value.is_some_and(is_letter_or_number)
    }
}

/// Mirrors `charBefore` in `emphasis-delimiters.ts`.
pub fn char_before(text: &[u16], index: usize) -> Option<CharRef<'_>> {
    if index == 0 || index > text.len() {
        return None;
    }
    let last = text[index - 1];
    if (0xDC00..=0xDFFF).contains(&last) && index >= 2 {
        let start = index - 2;
        let value = decode_char_at(text, start).map(|(ch, _)| ch);
        return Some(CharRef {
            units: &text[start..index],
            value,
        });
    }
    let value = decode_char_at(text, index - 1).map(|(ch, _)| ch);
    Some(CharRef {
        units: &text[index - 1..index],
        value,
    })
}

/// Mirrors `charAt` in `emphasis-delimiters.ts`.
pub fn char_at(text: &[u16], index: usize) -> Option<CharRef<'_>> {
    if index >= text.len() {
        return None;
    }
    let (value, len) = match decode_char_at(text, index) {
        Some((ch, len)) => (Some(ch), len),
        None => (None, 1),
    };
    Some(CharRef {
        units: &text[index..index + len],
        value,
    })
}

#[inline]
pub fn is_letter_or_number(ch: char) -> bool {
    matches!(
        ch.general_category_group(),
        GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number
    )
}

#[inline]
pub fn is_punctuation_or_symbol(ch: char) -> bool {
    matches!(
        ch.general_category_group(),
        GeneralCategoryGroup::Punctuation | GeneralCategoryGroup::Symbol
    )
}

/// JavaScript `\p{L}`, `\p{N}` or `_` test for one character string.
pub fn is_word_slice(text: &[u16]) -> bool {
    let Some(first) = text.first().copied() else {
        return false;
    };
    if is_ascii_word(first) {
        return true;
    }
    decode_char_at(text, 0).is_some_and(|(ch, _)| is_letter_or_number(ch) || ch == '_')
}

/// Whether the character at `index` is a word character.
pub fn is_word_at(text: &[u16], index: usize) -> bool {
    char_at(text, index).is_some_and(|ch| is_word_slice(ch.units))
}

/// JavaScript `String.prototype.trim` end index.
pub fn js_trim_end(text: &[u16]) -> usize {
    let mut end = text.len();
    while end > 0 && is_js_whitespace(text[end - 1]) {
        end -= 1;
    }
    end
}

/// JavaScript `String.prototype.trim` start index.
pub fn js_trim_start(text: &[u16]) -> usize {
    let mut start = 0;
    while start < text.len() && is_js_whitespace(text[start]) {
        start += 1;
    }
    start
}

/// JavaScript `String.prototype.trim`.
pub fn js_trim(text: &[u16]) -> &[u16] {
    let start = js_trim_start(text);
    let end = js_trim_end(text);
    if start > end {
        &text[text.len()..]
    } else {
        &text[start..end]
    }
}

pub fn find_unit(text: &[u16], from: usize, needle: u16) -> Option<usize> {
    text.get(from..)?
        .iter()
        .position(|unit| *unit == needle)
        .map(|offset| from + offset)
}

pub fn rfind_unit(text: &[u16], end: usize, needle: u16) -> Option<usize> {
    text.get(..end)?.iter().rposition(|unit| *unit == needle)
}

pub fn ascii_eq_ignore_case(units: &[u16], ascii: &[u8]) -> bool {
    units.len() == ascii.len()
        && units
            .iter()
            .zip(ascii)
            .all(|(unit, byte)| ascii_fold(*unit) == Some(*byte))
}

pub fn ascii_eq(units: &[u16], ascii: &[u8]) -> bool {
    units.len() == ascii.len()
        && units
            .iter()
            .zip(ascii)
            .all(|(unit, byte)| *unit == *byte as u16)
}

pub fn starts_with_ascii(units: &[u16], ascii: &[u8]) -> bool {
    units.len() >= ascii.len() && ascii_eq(&units[..ascii.len()], ascii)
}

pub fn ends_with_ascii(units: &[u16], ascii: &[u8]) -> bool {
    units.len() >= ascii.len() && ascii_eq(&units[units.len() - ascii.len()..], ascii)
}

/// Builds a `Vec<u16>` from an ASCII string literal.
pub fn wide(ascii: &str) -> Vec<u16> {
    ascii.encode_utf16().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_whitespace_matches_ecmascript() {
        assert!(is_js_whitespace(0xFEFF));
        assert!(!is_js_whitespace(0x0085));
        assert!(is_js_whitespace(0x2028));
    }

    #[test]
    fn char_before_combines_a_low_surrogate_with_the_preceding_unit() {
        let text: Vec<u16> = "a😀".encode_utf16().collect();
        let before = char_before(&text, text.len()).unwrap();
        assert_eq!(before.value, Some('😀'));
        assert_eq!(before.units.len(), 2);
    }

    #[test]
    fn lone_surrogates_are_preserved_and_not_letters() {
        let text = [0xD83D, b'a' as u16];
        assert!(!is_word_at(&text, 0));
        assert!(is_word_at(&text, 1));
    }
}
