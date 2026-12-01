//! KaTeX completion, ported from `katex-handler.ts`.

use crate::scan::{REGION_PROSE, Scan, count_double_pairs};
use crate::text::{ends_with_ascii, find_unit};

fn count_single_dollars(scan: &Scan<'_>) -> usize {
    let text = scan.text;
    let mut count = 0;
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'\\' as u16 {
            i += 2;
            continue;
        }
        if scan.regions[i] != REGION_PROSE {
            i += 1;
            continue;
        }
        if text[i] == b'$' as u16 {
            if text.get(i + 1) == Some(&(b'$' as u16)) {
                i += 2;
                continue;
            }
            count += 1;
        }
        i += 1;
    }
    count
}

fn add_closing_katex(text: &[u16]) -> Vec<u16> {
    if ends_with_ascii(text, b"$") && !ends_with_ascii(text, b"$$") {
        let mut output = Vec::with_capacity(text.len() + 1);
        output.extend_from_slice(text);
        output.push(b'$' as u16);
        return output;
    }

    let first_pair = text
        .windows(2)
        .position(|pair| pair == [b'$' as u16, b'$' as u16]);
    let newline_after =
        first_pair.is_some_and(|index| find_unit(text, index, b'\n' as u16).is_some());
    let mut output = Vec::with_capacity(text.len() + 3);
    output.extend_from_slice(text);
    if newline_after && !ends_with_ascii(text, b"\n") {
        output.push(b'\n' as u16);
    }
    output.push(b'$' as u16);
    output.push(b'$' as u16);
    output
}

pub fn handle_incomplete_block_katex(text: &[u16]) -> Vec<u16> {
    let scan = Scan::new(text);
    if count_double_pairs(&scan, b'$' as u16) % 2 == 0 {
        return text.to_vec();
    }
    add_closing_katex(text)
}

pub fn handle_incomplete_inline_katex(text: &[u16]) -> Vec<u16> {
    let scan = Scan::new(text);
    if count_single_dollars(&scan) % 2 == 1 {
        let mut output = Vec::with_capacity(text.len() + 1);
        output.extend_from_slice(text);
        output.push(b'$' as u16);
        output
    } else {
        text.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remend_block(text: &str) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&handle_incomplete_block_katex(&units)).unwrap()
    }

    fn remend_inline(text: &str) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&handle_incomplete_inline_katex(&units)).unwrap()
    }

    #[test]
    fn closes_block_math() {
        assert_eq!(remend_block("$$x"), "$$x$$");
        assert_eq!(remend_block("$$x$"), "$$x$$");
    }

    #[test]
    fn closes_inline_math() {
        assert_eq!(remend_inline("$x"), "$x$");
        assert_eq!(remend_inline("$x$"), "$x$");
    }
}
