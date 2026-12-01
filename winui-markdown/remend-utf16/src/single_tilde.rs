//! Escapes a single `~` between word characters, ported from
//! `single-tilde-handler.ts`.

use crate::code_block_utils::is_inside_code_block;
use crate::scan::Scan;
use crate::text::{ascii_fold, char_at, is_ascii_word, is_js_whitespace, is_word_slice, unit};

fn is_url_char(unit: u16) -> bool {
    !is_js_whitespace(unit)
        && !matches!(
            unit,
            u if u == b'"' as u16
                || u == b'\'' as u16
                || u == b'<' as u16
                || u == b'>' as u16
                || u == b'`' as u16
                || u == b'(' as u16
                || u == b')' as u16
                || u == b'[' as u16
                || u == b']' as u16
        )
}

fn is_scheme_letter(unit: u16, expected: u8) -> bool {
    if expected.is_ascii_alphabetic() {
        ascii_fold(unit) == Some(expected.to_ascii_lowercase())
    } else {
        unit == expected as u16
    }
}

fn starts_scheme(text: &[u16], start: usize, https: bool) -> bool {
    let scheme = if https {
        b"https://".as_slice()
    } else {
        b"http://".as_slice()
    };
    text.len() >= start + scheme.len()
        && text[start..start + scheme.len()]
            .iter()
            .zip(scheme)
            .all(|(unit, expected)| is_scheme_letter(*unit, *expected))
}

fn is_protocol_url_char(unit: u16) -> bool {
    is_url_char(unit)
}

fn url_rest_end(text: &[u16], mut i: usize) -> usize {
    while i < text.len() {
        let current = text[i];
        if is_protocol_url_char(current) {
            i += 1;
            continue;
        }
        if current == b'(' as u16 {
            let mut j = i + 1;
            while j < text.len() && is_protocol_url_char(text[j]) {
                j += 1;
            }
            if unit(text, j) == Some(b')' as u16) {
                i = j + 1;
                continue;
            }
        }
        break;
    }
    i
}

fn try_html_tag(text: &[u16], start: usize) -> Option<usize> {
    if unit(text, start) != Some(b'<' as u16) {
        return None;
    }
    let first = unit(text, start + 1)?;
    if !ascii_fold(first).is_some_and(|byte| byte.is_ascii_lowercase()) {
        return None;
    }
    let mut i = start + 2;
    while i < text.len() {
        let current = text[i];
        if is_ascii_word(current) || current == b'-' as u16 {
            i += 1;
        } else {
            break;
        }
    }
    let whitespace = unit(text, i)?;
    if !is_js_whitespace(whitespace) {
        return None;
    }
    i += 1;
    while i < text.len() {
        match text[i] {
            u if u == b'<' as u16 || u == b'\n' as u16 => return None,
            u if u == b'>' as u16 => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn try_protocol_url(text: &[u16], start: usize) -> Option<usize> {
    let scheme_start = if start == 0 {
        0
    } else {
        let character = char_at(text, start)?;
        if character.units.len() == 1 && ascii_fold(character.units[0]).is_some() {
            return None;
        }
        start + character.units.len()
    };
    let scheme_end = if starts_scheme(text, scheme_start, true) {
        scheme_start + 8
    } else if starts_scheme(text, scheme_start, false) {
        scheme_start + 7
    } else {
        return None;
    };
    Some(url_rest_end(text, scheme_end))
}

fn try_www_url(text: &[u16], start: usize) -> Option<usize> {
    let scheme_start = if start == 0 {
        0
    } else {
        let previous = text[start];
        if !matches!(
            previous,
            u if u == b'\t' as u16
                || u == b'\n' as u16
                || u == b'\r' as u16
                || u == b' ' as u16
                || u == b'(' as u16
                || u == b'*' as u16
                || u == b'_' as u16
                || u == b'[' as u16
                || u == b']' as u16
                || u == b'~' as u16
        ) {
            return None;
        }
        start + 1
    };
    let prefix = b"www.";
    if text.len() < scheme_start + prefix.len()
        || !text[scheme_start..scheme_start + prefix.len()]
            .iter()
            .zip(prefix)
            .all(|(unit, expected)| is_scheme_letter(*unit, *expected))
    {
        return None;
    }
    Some(url_rest_end(text, scheme_start + prefix.len()))
}

fn try_single_tilde(text: &[u16], start: usize) -> Option<(usize, usize)> {
    let character = char_at(text, start)?;
    if !is_word_slice(character.units) {
        return None;
    }
    let tilde = start + character.units.len();
    if unit(text, tilde) != Some(b'~' as u16) {
        return None;
    }
    if unit(text, tilde + 1) == Some(b'~' as u16) {
        return None;
    }
    if !crate::text::is_word_at(text, tilde + 1) {
        return None;
    }
    Some((character.units.len(), tilde + 1))
}

/// Port of `handleSingleTildeEscape`.
pub fn handle_single_tilde_escape(text: &[u16]) -> Vec<u16> {
    if !text.contains(&(b'~' as u16)) {
        return text.to_vec();
    }

    let scan = Scan::new(text);
    let mut output = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if let Some(end) = try_html_tag(text, i) {
            output.extend_from_slice(&text[i..end]);
            i = end;
            continue;
        }
        if let Some(end) = try_protocol_url(text, i) {
            output.extend_from_slice(&text[i..end]);
            i = end;
            continue;
        }
        if let Some(end) = try_www_url(text, i) {
            output.extend_from_slice(&text[i..end]);
            i = end;
            continue;
        }
        if let Some((preceding_len, end)) = try_single_tilde(text, i) {
            let tilde_offset = i + preceding_len;
            if is_inside_code_block(&scan, tilde_offset) {
                output.extend_from_slice(&text[i..end]);
            } else {
                output.extend_from_slice(&text[i..tilde_offset]);
                output.push(b'\\' as u16);
                output.push(b'~' as u16);
            }
            i = end;
            continue;
        }
        output.push(text[i]);
        i += 1;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remend(text: &str) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&handle_single_tilde_escape(&units)).unwrap()
    }

    #[test]
    fn escapes_between_word_characters() {
        assert_eq!(remend("20~25°C"), "20\\~25°C");
        assert_eq!(remend("~~strike~~"), "~~strike~~");
        assert_eq!(remend("a ~~ b"), "a ~~ b");
    }

    #[test]
    fn leaves_urls_and_tags_alone() {
        assert_eq!(remend("https://example.com/a~b"), "https://example.com/a~b");
        assert_eq!(remend("<a data-x=\"a~b\">"), "<a data-x=\"a~b\">");
    }

    #[test]
    fn handles_an_astral_preceding_word_character() {
        assert_eq!(remend("𐐀~a"), "𐐀\\~a");
    }
}
