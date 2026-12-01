//! Completes an unclosed inline code span, ported from
//! `inline-code-handler.ts`.

use crate::inline_block::find_inline_block_start;
use crate::scan::Scan;
use crate::text::{is_js_whitespace, js_trim, rfind_unit};

fn whitespace_or_markers(text: &[u16]) -> bool {
    text.iter().all(|unit| {
        is_js_whitespace(*unit)
            || matches!(
                *unit,
                u if u == b'_' as u16
                    || u == b'~' as u16
                    || u == b'*' as u16
                    || u == b'`' as u16
            )
    })
}

pub fn handle_incomplete_inline_code(text: &[u16]) -> Vec<u16> {
    let scan = Scan::new(text);
    if scan.open_fence.is_some() {
        return text.to_vec();
    }
    let Some(span) = scan.open_span else {
        return text.to_vec();
    };
    if span.start < find_inline_block_start(&scan) {
        return text.to_vec();
    }

    let mut end = text.len();
    while end > 0 && is_js_whitespace(text[end - 1]) {
        end -= 1;
    }

    let content_start = span.start + span.run_length;
    if content_start > end {
        return text.to_vec();
    }
    let content = &text[content_start..end];
    if content.is_empty() || whitespace_or_markers(content) {
        return text.to_vec();
    }

    let mut trailing_run = 0;
    let mut i = end;
    while i > 0 && text[i - 1] == b'`' as u16 {
        trailing_run += 1;
        i -= 1;
    }
    if trailing_run >= span.run_length {
        return text.to_vec();
    }

    let run_start = end - trailing_run;
    let line_start = rfind_unit(text, run_start, b'\n' as u16).map_or(0, |index| index + 1);
    let opens_fence = trailing_run > 0
        && span.run_length >= 3
        && js_trim(&text[line_start..run_start]).is_empty();

    let mut output = Vec::with_capacity(text.len() + span.run_length);
    output.extend_from_slice(&text[..end]);
    if opens_fence {
        output.push(b' ' as u16);
        output.extend(std::iter::repeat_n(b'`' as u16, span.run_length));
    } else {
        output.extend(std::iter::repeat_n(
            b'`' as u16,
            span.run_length - trailing_run,
        ));
    }
    output.extend_from_slice(&text[end..]);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remend(text: &str) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&handle_incomplete_inline_code(&units)).unwrap()
    }

    #[test]
    fn closes_an_open_span() {
        assert_eq!(remend("a `code"), "a `code`");
        assert_eq!(remend("a ``code`` still"), "a ``code`` still");
        assert_eq!(remend("a ``code`"), "a ``code``");
    }

    #[test]
    fn ignores_an_empty_span() {
        assert_eq!(remend("a `"), "a `");
    }
}
