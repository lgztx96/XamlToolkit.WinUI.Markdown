//! Shared text predicates and bracket helpers, ported from `utils.ts`.

use crate::scan::{
    Scan, in_html_tag_at, in_link_url_at, in_math_at, is_complete_span_at, is_fence_at,
};
use crate::text::is_js_whitespace;

pub fn is_whitespace_char(unit: u16) -> bool {
    is_js_whitespace(unit)
}

pub fn is_within_code_block(text: &[u16], position: usize) -> bool {
    is_fence_at(&Scan::new(text), position)
}

pub fn find_matching_opening_bracket(scan: &Scan<'_>, close_index: usize) -> Option<usize> {
    let mut depth = 1i32;
    let mut i = close_index;
    while i > 0 {
        i -= 1;
        if is_complete_span_at(scan, i) {
            continue;
        }
        match scan.text[i] {
            u if u == b']' as u16 => depth += 1,
            u if u == b'[' as u16 => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn find_matching_closing_bracket(scan: &Scan<'_>, open_index: usize) -> Option<usize> {
    let mut depth = 1i32;
    for i in open_index + 1..scan.text.len() {
        if is_complete_span_at(scan, i) {
            continue;
        }
        match scan.text[i] {
            u if u == b'[' as u16 => depth += 1,
            u if u == b']' as u16 => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn is_within_math_block(text: &[u16], position: usize) -> bool {
    in_math_at(&Scan::new(text), position, true)
}

pub fn is_within_link_or_image_url(text: &[u16], position: usize) -> bool {
    in_link_url_at(&Scan::new(text), position)
}

pub fn is_within_html_tag(text: &[u16], position: usize) -> bool {
    in_html_tag_at(&Scan::new(text), position)
}

/// Whether a marker sequence is a horizontal rule on its own line.
pub fn is_horizontal_rule(text: &[u16], marker_index: usize, marker: u16) -> bool {
    let mut line_start = 0;
    let mut i = marker_index;
    while i > 0 {
        i -= 1;
        if text[i] == b'\n' as u16 {
            line_start = i + 1;
            break;
        }
    }
    let line_end = crate::text::find_unit(text, marker_index, b'\n' as u16).unwrap_or(text.len());
    let line = &text[line_start..line_end];

    let mut marker_count = 0;
    for unit in line {
        if *unit == marker {
            marker_count += 1;
        } else if *unit != b' ' as u16 && *unit != b'\t' as u16 {
            return false;
        }
    }
    marker_count >= 3
}

pub fn is_word_char(unit: u16) -> bool {
    crate::text::is_ascii_word(unit)
}
