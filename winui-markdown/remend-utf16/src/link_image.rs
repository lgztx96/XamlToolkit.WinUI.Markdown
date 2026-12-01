//! Incomplete link and image healing, ported from `link-image-handler.ts`.

use crate::code_block_utils::is_inside_code_block;
use crate::inline_block::find_inline_block_start;
use crate::inline_code::handle_incomplete_inline_code;
use crate::scan::{Scan, is_complete_span_at, is_fence_at};
use crate::text::{find_unit, js_trim_end, rfind_unit, unit};
use crate::utils::find_matching_opening_bracket;

pub const INCOMPLETE_IMAGE_PLACEHOLDER: &str = "streamdown:incomplete-image";
pub const INCOMPLETE_LINK_PLACEHOLDER: &str = "streamdown:incomplete-link";

const MAX_DESTINATION_SCAN: usize = 2048;
const OPEN: isize = -1;
const INVALID: isize = -2;

fn is_space(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| {
        unit == b' ' as u16 || unit == b'\t' as u16 || unit == b'\n' as u16 || unit == b'\r' as u16
    })
}

fn skip_spaces(text: &[u16], i: usize, limit: usize) -> usize {
    let mut j = i;
    while j < limit && is_space(Some(text[j])) {
        j += 1;
    }
    j
}

fn scan_angle_destination(text: &[u16], i: usize, limit: usize) -> isize {
    let mut j = i + 1;
    while j < limit && text[j] != b'>' as u16 {
        if text[j] == b'\n' as u16 || text[j] == b'<' as u16 {
            return INVALID;
        }
        j += if text[j] == b'\\' as u16 { 2 } else { 1 };
    }
    if j < limit { (j + 1) as isize } else { OPEN }
}

fn scan_bare_destination(text: &[u16], i: usize, limit: usize) -> (usize, bool) {
    let mut depth = 0usize;
    let mut j = i;
    while j < limit && !is_space(Some(text[j])) {
        if text[j] == b'\\' as u16 {
            j += 2;
            continue;
        }
        if text[j] == b'(' as u16 {
            depth += 1;
        } else if text[j] == b')' as u16 {
            if depth == 0 {
                return (j, true);
            }
            depth -= 1;
        }
        j += 1;
    }
    (j, false)
}

fn scan_title(text: &[u16], i: usize, limit: usize) -> isize {
    let closer = match unit(text, i) {
        Some(unit) if unit == b'"' as u16 => b'"' as u16,
        Some(unit) if unit == b'\'' as u16 => b'\'' as u16,
        Some(unit) if unit == b'(' as u16 => b')' as u16,
        _ => return INVALID,
    };
    let mut j = i + 1;
    while j < limit && text[j] != closer {
        j += if text[j] == b'\\' as u16 { 2 } else { 1 };
    }
    if j < limit { (j + 1) as isize } else { OPEN }
}

/// Where the link whose `(` is at `open` ends, or `None` when no closing `)`
/// was found in the scanned region.
pub fn find_link_close(text: &[u16], open: usize) -> Option<usize> {
    let limit = text.len().min(open + 1 + MAX_DESTINATION_SCAN);
    let settle = |result: isize| {
        if result == OPEN && limit == text.len() {
            None
        } else {
            find_unit(text, open + 1, b')' as u16)
        }
    };

    let mut i = skip_spaces(text, open + 1, limit);
    if unit(text, i) == Some(b'<' as u16) {
        let next = scan_angle_destination(text, i, limit);
        if next < 0 {
            return settle(next);
        }
        i = next as usize;
    } else {
        let (end, closes) = scan_bare_destination(text, i, limit);
        if closes {
            return Some(end);
        }
        i = end;
    }

    i = skip_spaces(text, i, limit);
    if i >= limit {
        return settle(OPEN);
    }
    if text[i] == b')' as u16 {
        return Some(i);
    }
    let after_title = scan_title(text, i, limit);
    if after_title < 0 {
        return settle(after_title);
    }
    i = skip_spaces(text, after_title as usize, limit);
    if i >= limit {
        return settle(OPEN);
    }
    if text[i] == b')' as u16 {
        Some(i)
    } else {
        settle(INVALID)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkMode {
    Protocol,
    TextOnly,
}

fn placeholder_image(alt_or_link_text: &[u16]) -> Vec<u16> {
    let mut output = crate::text::wide("![");
    output.extend_from_slice(alt_or_link_text);
    output.extend(crate::text::wide("]("));
    output.extend(crate::text::wide(INCOMPLETE_IMAGE_PLACEHOLDER));
    output.push(b')' as u16);
    output
}

fn handle_incomplete_url(
    text: &[u16],
    last_paren_index: usize,
    link_mode: LinkMode,
    block_start: usize,
    scan: &Scan<'_>,
) -> Option<Vec<u16>> {
    if find_link_close(text, last_paren_index + 1).is_some() {
        return None;
    }
    let open_bracket_index = find_matching_opening_bracket(scan, last_paren_index)?;
    if open_bracket_index < block_start || is_inside_code_block(scan, open_bracket_index) {
        return None;
    }

    let is_image = open_bracket_index > 0 && text[open_bracket_index - 1] == b'!' as u16;
    let start_index = if is_image {
        open_bracket_index - 1
    } else {
        open_bracket_index
    };
    let alt = &text[open_bracket_index + 1..last_paren_index];

    let mut output = text[..start_index].to_vec();
    if is_image {
        output.extend(placeholder_image(alt));
    } else if link_mode == LinkMode::TextOnly {
        output.extend_from_slice(alt);
    } else {
        output.push(b'[' as u16);
        output.extend_from_slice(alt);
        output.extend(crate::text::wide("]("));
        output.extend(crate::text::wide(INCOMPLETE_LINK_PLACEHOLDER));
        output.push(b')' as u16);
    }
    Some(output)
}

struct BracketIndex {
    close_of: Vec<i32>,
    last_close: Option<usize>,
    last_paren: Option<usize>,
}

fn index_brackets(text: &[u16], scan: &Scan<'_>) -> BracketIndex {
    let mut close_of = vec![-1i32; text.len()];
    let mut open = Vec::new();
    for (i, unit) in text.iter().copied().enumerate() {
        if is_complete_span_at(scan, i) {
            continue;
        }
        if unit == b'[' as u16 {
            open.push(i);
        } else if unit == b']' as u16 {
            if let Some(start) = open.pop() {
                close_of[start] = i as i32;
            }
        }
    }
    BracketIndex {
        close_of,
        last_close: text.iter().rposition(|unit| *unit == b']' as u16),
        last_paren: text.iter().rposition(|unit| *unit == b')' as u16),
    }
}

fn find_first_incomplete_bracket(
    text: &[u16],
    max_pos: usize,
    block_start: usize,
    brackets: &BracketIndex,
    scan: &Scan<'_>,
) -> usize {
    let mut j = block_start;
    while j < max_pos {
        if text[j] == b'[' as u16 && !is_inside_code_block(scan, j) {
            if j > 0 && text[j - 1] == b'!' as u16 {
                j += 1;
                continue;
            }
            let closing = brackets.close_of[j];
            if closing == -1 {
                return j;
            }
            let closing = closing as usize;
            if closing + 1 < text.len()
                && text[closing + 1] == b'(' as u16
                && brackets.last_paren.is_some_and(|last| last >= closing + 2)
                && let Some(link_close) = find_link_close(text, closing + 1)
            {
                j = link_close;
            }
        }
        j += 1;
    }
    max_pos
}

fn handle_incomplete_text(
    text: &[u16],
    i: usize,
    link_mode: LinkMode,
    block_start: usize,
    brackets: &BracketIndex,
    scan: &Scan<'_>,
) -> Option<Vec<u16>> {
    let is_image = i > 0 && text[i - 1] == b'!' as u16;
    let open_index = if is_image { i - 1 } else { i };

    if brackets.last_close.is_none_or(|last| last <= i) {
        let before = &text[..open_index];
        if is_image {
            let alt = &text[i + 1..];
            let mut output = before.to_vec();
            output.extend(placeholder_image(alt));
            return Some(output);
        }
        if link_mode == LinkMode::TextOnly {
            let first = find_first_incomplete_bracket(text, i, block_start, brackets, scan);
            let mut output = Vec::with_capacity(text.len() - 1);
            output.extend_from_slice(&text[..first]);
            output.extend_from_slice(&text[first + 1..]);
            return Some(output);
        }
        let mut output = text.to_vec();
        output.extend(crate::text::wide("]("));
        output.extend(crate::text::wide(INCOMPLETE_LINK_PLACEHOLDER));
        output.push(b')' as u16);
        return Some(output);
    }

    let closing_index = brackets.close_of[i];
    if closing_index == -1 {
        let before = &text[..open_index];
        if is_image {
            let alt = &text[i + 1..];
            let mut output = before.to_vec();
            output.extend(placeholder_image(alt));
            return Some(output);
        }
        if link_mode == LinkMode::TextOnly {
            let first = find_first_incomplete_bracket(text, i, block_start, brackets, scan);
            let mut output = Vec::with_capacity(text.len() - 1);
            output.extend_from_slice(&text[..first]);
            output.extend_from_slice(&text[first + 1..]);
            return Some(output);
        }
        let mut output = text.to_vec();
        output.extend(crate::text::wide("]("));
        output.extend(crate::text::wide(INCOMPLETE_LINK_PLACEHOLDER));
        output.push(b')' as u16);
        return Some(output);
    }

    None
}

fn opens_complete_link(text: &[u16], open: usize, brackets: &BracketIndex) -> bool {
    let close = brackets.close_of[open];
    if close == -1 {
        return false;
    }
    let close = close as usize;
    text.get(close + 1) == Some(&(b'(' as u16))
        && brackets.last_paren.is_some_and(|last| last >= close + 2)
        && find_link_close(text, close + 1).is_some()
}

fn rfind_pair(text: &[u16], first: u16, second: u16) -> Option<usize> {
    if text.len() < 2 {
        return None;
    }
    (0..text.len() - 1)
        .rev()
        .find(|index| text[*index] == first && text[*index + 1] == second)
}

fn heal_trailing_link_or_image(text: &[u16], link_mode: LinkMode) -> Vec<u16> {
    let scan = Scan::new(text);
    let block_start = find_inline_block_start(&scan);

    if let Some(last_paren) = rfind_pair(text, b']' as u16, b'(' as u16)
        && last_paren >= block_start
        && !is_inside_code_block(&scan, last_paren)
        && let Some(result) = handle_incomplete_url(text, last_paren, link_mode, block_start, &scan)
    {
        return result;
    }

    let brackets = index_brackets(text, &scan);
    let mut encloses_link = false;
    let mut i = text.iter().rposition(|unit| *unit == b'[' as u16);
    while let Some(index) = i {
        if index < block_start {
            break;
        }
        let is_link = !((index > 0 && text[index - 1] == b'!' as u16)
            || is_fence_at(&scan, index)
            || is_complete_span_at(&scan, index));
        if is_link && encloses_link {
            i = rfind_unit(text, index, b'[' as u16);
            continue;
        }
        let closes_here = is_link && opens_complete_link(text, index, &brackets);
        encloses_link |= closes_here;
        if !(closes_here || is_inside_code_block(&scan, index))
            && let Some(result) =
                handle_incomplete_text(text, index, link_mode, block_start, &brackets, &scan)
        {
            return result;
        }
        i = rfind_unit(text, index, b'[' as u16);
    }

    text.to_vec()
}

fn heal_links_and_images(text: &[u16], link_mode: LinkMode) -> Vec<u16> {
    let mut current = text.to_vec();
    for _ in 0..MAX_HEAL_PASSES {
        let next = heal_trailing_link_or_image(&current, link_mode);
        if next == current {
            return next;
        }
        current = next;
    }
    current
}

fn ends_with_placeholder(text: &[u16]) -> bool {
    crate::text::ends_with_ascii(text, b"](streamdown:incomplete-link)")
        || crate::text::ends_with_ascii(
            text,
            format!("]({INCOMPLETE_IMAGE_PLACEHOLDER})").as_bytes(),
        )
}

pub const MAX_HEAL_PASSES: usize = 32;

pub fn handle_incomplete_links_and_images(
    text: &[u16],
    link_mode: LinkMode,
    close_inline_code: bool,
) -> Vec<u16> {
    let healed = heal_links_and_images(text, link_mode);
    if healed != text || !close_inline_code || ends_with_placeholder(text) {
        return healed;
    }

    let scan = Scan::new(text);
    let Some(span) = scan.open_span else {
        return text.to_vec();
    };
    if rfind_unit(text, span.start + 1, b'[' as u16).is_none() {
        return text.to_vec();
    }

    let body_end = js_trim_end(text);
    let body = &text[..body_end];
    let closed = handle_incomplete_inline_code(body);
    if closed == body {
        return text.to_vec();
    }
    let relinked = heal_links_and_images(&closed, link_mode);
    if relinked == closed {
        return text.to_vec();
    }
    let mut output = relinked;
    output.extend_from_slice(&text[body_end..]);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remend(text: &str, mode: LinkMode) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&handle_incomplete_links_and_images(&units, mode, true)).unwrap()
    }

    #[test]
    fn heals_an_incomplete_link() {
        assert_eq!(remend("[label](https://exa", LinkMode::TextOnly), "label");
        assert_eq!(
            remend("[label](https://exa", LinkMode::Protocol),
            "[label](streamdown:incomplete-link)"
        );
    }

    #[test]
    fn heals_a_linked_incomplete_image() {
        assert_eq!(
            remend("[![logo](https://example.com/lo", LinkMode::TextOnly),
            "![logo](streamdown:incomplete-image)"
        );
        assert_eq!(
            remend("[![logo](https://example.com/lo", LinkMode::Protocol),
            "[![logo](streamdown:incomplete-image)](streamdown:incomplete-link)"
        );
    }

    #[test]
    fn keeps_complete_links() {
        let text = "[label](https://example.com)";
        assert_eq!(remend(text, LinkMode::Protocol), text);
    }
}
