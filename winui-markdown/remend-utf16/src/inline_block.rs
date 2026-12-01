//! Finds the start of the last inline block, ported from `inline-block.ts`.

use crate::scan::{ContainerPrefix, Scan, is_fence_at, skip_container_prefix};
use crate::text::{find_unit, is_ascii_digit, js_trim};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Paragraph {
    None,
    Top,
    Contained,
}

fn paragraph_in(prefix: ContainerPrefix) -> Paragraph {
    if prefix.list_indent > 0 || prefix.quote_depth > 0 {
        Paragraph::Contained
    } else {
        Paragraph::Top
    }
}

fn starts_empty_item(
    content: &[u16],
    paragraph: Paragraph,
    prefix: ContainerPrefix,
    line_start: usize,
) -> bool {
    empty_item(content)
        && (paragraph == Paragraph::None
            || (paragraph == Paragraph::Contained
                && prefix.quote_depth == 0
                && prefix.content_start == line_start))
}

fn line_starting(text: &[u16], line_start: usize, line_end: usize) -> &[u16] {
    &text[line_start..line_end]
}

fn heading(line: &[u16]) -> bool {
    let hashes = line.iter().take_while(|unit| **unit == b'#' as u16).count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    match line.get(hashes) {
        None => true,
        Some(unit) => *unit == b' ' as u16 || *unit == b'\t' as u16,
    }
}

fn thematic_break(line: &[u16]) -> bool {
    let Some(first) = line.first().copied() else {
        return false;
    };
    if !matches!(
        first,
        u if u == b'*' as u16 || u == b'-' as u16 || u == b'_' as u16
    ) {
        return false;
    }
    let mut count = 0;
    for unit in line {
        if *unit == first {
            count += 1;
        } else if *unit != b' ' as u16 && *unit != b'\t' as u16 {
            return false;
        }
    }
    count >= 3
}

fn setext_underline(line: &[u16]) -> bool {
    let Some(first) = line.first().copied() else {
        return false;
    };
    if first != b'=' as u16 && first != b'-' as u16 {
        return false;
    }
    let mut i = 0;
    while i < line.len() && line[i] == first {
        i += 1;
    }
    i > 0
        && line[i..]
            .iter()
            .all(|unit| *unit == b' ' as u16 || *unit == b'\t' as u16)
}

fn empty_item(line: &[u16]) -> bool {
    let Some(first) = line.first().copied() else {
        return false;
    };
    if matches!(
        first,
        u if u == b'*' as u16 || u == b'-' as u16 || u == b'+' as u16
    ) {
        return line.len() == 1;
    }
    let digits = line
        .iter()
        .take_while(|unit| is_ascii_digit(**unit))
        .count();
    if digits == 0 || digits > 9 {
        return false;
    }
    if !matches!(line.get(digits), Some(u) if *u == b'.' as u16 || *u == b')' as u16) {
        return false;
    }
    line.len() == digits + 1
}

fn dash_placeholder(line: &[u16]) -> bool {
    matches!(line, [dash, 0x200B] if *dash == b'-' as u16)
        || matches!(line, [first, second, 0x200B] if *first == b'-' as u16 && *second == b'-' as u16)
}

/// Index where the text's last inline block starts.
pub fn find_inline_block_start(scan: &Scan<'_>) -> usize {
    let text = scan.text;
    let mut start = 0;
    let mut quote_depth = 0;
    let mut ends_block = false;
    let mut paragraph = Paragraph::None;

    let mut line_start = 0;
    while line_start <= text.len() {
        let line_end = find_unit(text, line_start, b'\n' as u16).unwrap_or(text.len());
        let next = line_end + 1;
        let prefix = skip_container_prefix(text, line_start, line_end);
        let content = js_trim(&text[prefix.content_start..line_end]);
        let trimmed_line = js_trim(line_starting(text, line_start, line_end));

        if line_end == text.len() && content.is_empty() {
            break;
        }
        if content.is_empty()
            || is_fence_at(scan, prefix.content_start)
            || thematic_break(trimmed_line)
            || thematic_break(content)
            || (setext_underline(content) && !ends_block)
            || (line_end < text.len() && starts_empty_item(content, paragraph, prefix, line_start))
        {
            start = next;
            ends_block = false;
            paragraph = Paragraph::None;
        } else if ends_block
            || prefix.list_indent > 0
            || prefix.quote_depth > quote_depth
            || dash_placeholder(content)
            || heading(content)
            || content.first() == Some(&(b'|' as u16))
        {
            start = prefix.content_start;
            ends_block = heading(content) || content.first() == Some(&(b'|' as u16));
            paragraph = if ends_block {
                Paragraph::None
            } else {
                paragraph_in(prefix)
            };
        } else if paragraph == Paragraph::None {
            paragraph = paragraph_in(prefix);
        }
        quote_depth = prefix.quote_depth;
        line_start = next;
    }

    start.min(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn block_start(text: &str) -> usize {
        let text = wide(text);
        find_inline_block_start(&Scan::new(&text))
    }

    #[test]
    fn skips_closed_blocks() {
        assert_eq!(block_start("first\n\nsecond"), 7);
        assert_eq!(block_start("# heading\n\nbody"), 11);
        assert_eq!(block_start("| a | b |\n| - | - |\nnext"), 20);
    }

    #[test]
    fn setext_dash_placeholder_starts_a_block() {
        assert_eq!(block_start("old\n-\u{200B}\nnext"), 4);
    }
}
