//! Protects incomplete setext underlines, ported from
//! `setext-heading-handler.ts`.

use crate::text::{is_ascii_digit, is_js_whitespace, js_trim, unit};

#[derive(Clone, Copy)]
struct ListItem<'a> {
    ordered: Option<&'a [u16]>,
    match_len: usize,
}

fn list_item(line: &[u16]) -> Option<ListItem<'_>> {
    let mut i = 0;
    while i < 3 && unit(line, i) == Some(b' ' as u16) {
        i += 1;
    }
    if let Some(current) = unit(line, i) {
        if matches!(
            current,
            u if u == b'-' as u16 || u == b'+' as u16 || u == b'*' as u16
        ) {
            i += 1;
            return match unit(line, i) {
                Some(u) if u == b' ' as u16 || u == b'\t' as u16 => {
                    let mut length = i + 1;
                    if line[i] == b' ' as u16 {
                        while unit(line, length) == Some(b' ' as u16) {
                            length += 1;
                        }
                    }
                    Some(ListItem {
                        ordered: None,
                        match_len: length,
                    })
                }
                _ => None,
            };
        }
    }

    let digits_start = i;
    while i < line.len() && i - digits_start < 9 && is_ascii_digit(line[i]) {
        i += 1;
    }
    let digits_end = i;
    if digits_end == digits_start {
        return None;
    }
    if !matches!(unit(line, i), Some(u) if u == b'.' as u16 || u == b')' as u16) {
        return None;
    }
    i += 1;
    match unit(line, i) {
        Some(u) if u == b' ' as u16 || u == b'\t' as u16 => {
            let mut length = i + 1;
            if line[i] == b' ' as u16 {
                while unit(line, length) == Some(b' ' as u16) {
                    length += 1;
                }
            }
            Some(ListItem {
                ordered: Some(&line[digits_start..digits_end]),
                match_len: length,
            })
        }
        _ => None,
    }
}

fn blockquote(line: &[u16]) -> bool {
    let mut i = 0;
    while i < 3 && unit(line, i) == Some(b' ' as u16) {
        i += 1;
    }
    unit(line, i) == Some(b'>' as u16)
}

fn indentation_width(line: &[u16]) -> usize {
    let mut width = 0;
    for unit in line {
        if *unit == b'\t' as u16 {
            width += 4 - (width % 4);
        } else if *unit == b' ' as u16 {
            width += 1;
        } else {
            break;
        }
    }
    width
}

fn starts_ordered_list(previous_lines: &[&[u16]]) -> bool {
    for line in previous_lines.iter().rev() {
        let Some(item) = list_item(line) else {
            return js_trim(line).is_empty() || blockquote(line);
        };
        let Some(ordered) = item.ordered else {
            // A bullet item in the run lets the ordered run start a list.
            return true;
        };
        if ordered == [b'1' as u16] {
            return true;
        }
    }
    true
}

fn outside_previous_container(
    previous_line: &[u16],
    last_line: &[u16],
    previous_lines: &[&[u16]],
) -> bool {
    if let Some(item) = list_item(previous_line) {
        if item.ordered.is_some() && !starts_ordered_list(previous_lines) {
            return false;
        }
        return indentation_width(last_line) < item.match_len;
    }
    blockquote(previous_line)
}

fn only_dashes(line: &[u16]) -> bool {
    matches!(line, [dash] if *dash == b'-' as u16)
        || matches!(line, [a, b] if *a == b'-' as u16 && *b == b'-' as u16)
}

fn only_equals(line: &[u16]) -> bool {
    matches!(line, [equals] if *equals == b'=' as u16)
        || matches!(line, [a, b] if *a == b'=' as u16 && *b == b'=' as u16)
}

fn marker_with_trailing_space(line: &[u16], marker: u16) -> bool {
    let mut i = 0;
    while unit(line, i).is_some_and(is_js_whitespace) {
        i += 1;
    }
    let start = i;
    while unit(line, i) == Some(marker) {
        i += 1;
    }
    let count = i - start;
    if !(1..=2).contains(&count) {
        return false;
    }
    if i >= line.len() || !is_js_whitespace(line[i]) {
        return false;
    }
    while i < line.len() && is_js_whitespace(line[i]) {
        i += 1;
    }
    i == line.len()
}

pub fn handle_incomplete_setext_heading(text: &[u16]) -> Vec<u16> {
    let Some(last_newline) = text.iter().rposition(|unit| *unit == b'\n' as u16) else {
        return text.to_vec();
    };
    let last_line = &text[last_newline + 1..];
    let previous_content = &text[..last_newline];
    let trimmed_last_line = js_trim(last_line);

    let previous_lines: Vec<&[u16]> = previous_content
        .split(|unit| *unit == b'\n' as u16)
        .collect();
    let previous_line = previous_lines.last().copied().unwrap_or(&[]);
    let has_previous_content = !js_trim(previous_line).is_empty();

    let protect_dash = only_dashes(trimmed_last_line)
        && !marker_with_trailing_space(last_line, b'-' as u16)
        && has_previous_content
        && !outside_previous_container(previous_line, last_line, &previous_lines);
    let protect_equals = only_equals(trimmed_last_line)
        && !marker_with_trailing_space(last_line, b'=' as u16)
        && has_previous_content;

    if protect_dash || protect_equals {
        let mut output = Vec::with_capacity(text.len() + 1);
        output.extend_from_slice(text);
        output.push(0x200B);
        output
    } else {
        text.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remend(text: &str) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&handle_incomplete_setext_heading(&units)).unwrap()
    }

    #[test]
    fn protects_a_partial_underline() {
        assert_eq!(remend("title\n-"), "title\n-\u{200B}");
        assert_eq!(remend("title\n="), "title\n=\u{200B}");
        assert_eq!(remend("title\n---"), "title\n---");
        assert_eq!(remend("title\n- "), "title\n- ");
    }

    #[test]
    fn does_not_protect_after_a_blockquote() {
        assert_eq!(remend("> quote\n-"), "> quote\n-");
    }
}
