//! Escapes `>` used as a comparison operator in a list item, ported from
//! `comparison-operator-handler.ts`.

use crate::code_block_utils::is_inside_code_block;
use crate::scan::Scan;
use crate::text::{is_ascii_digit, is_js_line_terminator, is_js_whitespace, unit};

struct Match {
    greater: usize,
    end: usize,
}

fn try_match(text: &[u16], start: usize) -> Option<Match> {
    let mut i = start;
    while i < text.len() && is_js_whitespace(text[i]) {
        i += 1;
    }

    match unit(text, i) {
        Some(current)
            if current == b'-' as u16 || current == b'*' as u16 || current == b'+' as u16 =>
        {
            i += 1;
        }
        _ => {
            let digits_start = i;
            while i < text.len() && is_ascii_digit(text[i]) {
                i += 1;
            }
            if i == digits_start
                || !matches!(unit(text, i), Some(u) if u == b'.' as u16 || u == b')' as u16)
            {
                return None;
            }
            i += 1;
        }
    }

    if unit(text, i) != Some(b' ' as u16) {
        return None;
    }
    while i < text.len() && text[i] == b' ' as u16 {
        i += 1;
    }

    if unit(text, i) != Some(b'>' as u16) {
        return None;
    }
    let greater = i;
    i += 1;

    if unit(text, i) == Some(b'=' as u16) {
        i += 1;
    }
    while i < text.len() && is_js_whitespace(text[i]) {
        i += 1;
    }
    if unit(text, i) == Some(b'$' as u16) {
        i += 1;
    }
    if i >= text.len() || !is_ascii_digit(text[i]) {
        return None;
    }
    Some(Match {
        greater,
        end: i + 1,
    })
}

fn line_starts(text: &[u16]) -> Vec<usize> {
    let mut starts = vec![0];
    for (index, unit) in text.iter().enumerate() {
        if is_js_line_terminator(*unit) {
            starts.push(index + 1);
        }
    }
    starts
}

/// Port of `handleComparisonOperators`.
pub fn handle_comparison_operators(text: &[u16]) -> Vec<u16> {
    if !text.contains(&(b'>' as u16)) {
        return text.to_vec();
    }
    let scan = Scan::new(text);
    let starts = line_starts(text);
    let mut matches = Vec::new();
    let mut next_start = 0;
    while next_start < starts.len() {
        let start = starts[next_start];
        if let Some(found) = try_match(text, start) {
            if !is_inside_code_block(&scan, start) {
                matches.push(found.greater);
            }
            let end = found.end;
            while next_start < starts.len() && starts[next_start] < end {
                next_start += 1;
            }
        } else {
            next_start += 1;
        }
    }

    if matches.is_empty() {
        return text.to_vec();
    }
    let mut output = Vec::with_capacity(text.len() + matches.len());
    let mut next_match = 0;
    for (index, unit) in text.iter().copied().enumerate() {
        if next_match < matches.len() && matches[next_match] == index {
            output.push(b'\\' as u16);
            next_match += 1;
        }
        output.push(unit);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remend(text: &str) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&handle_comparison_operators(&units)).unwrap()
    }

    #[test]
    fn escapes_list_comparisons() {
        assert_eq!(remend("- > 25: expensive"), "- \\> 25: expensive");
        assert_eq!(remend("1. >= 10"), "1. \\>= 10");
        assert_eq!(remend("- >25"), "- \\>25");
    }

    #[test]
    fn leaves_quotes_alone() {
        assert_eq!(remend("- item\n- > quote"), "- item\n- > quote");
    }
}
