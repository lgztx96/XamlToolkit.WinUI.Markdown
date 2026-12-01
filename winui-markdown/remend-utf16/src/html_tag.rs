//! Removes a trailing incomplete HTML tag, ported from
//! `html-tag-handler.ts`.

use crate::code_block_utils::is_inside_code_block;
use crate::scan::{Scan, in_math_at};
use crate::text::{is_ascii_letter, js_trim_end, unit};

fn starts_tag(text: &[u16], index: usize) -> bool {
    unit(text, index + 1).is_some_and(|next| is_ascii_letter(next) || next == b'/' as u16)
}

fn has_math_delimiters(text: &[u16]) -> bool {
    text.contains(&(b'$' as u16))
        || text
            .windows(2)
            .any(|pair| pair == [b'\\' as u16, b'[' as u16] || pair == [b'\\' as u16, b'(' as u16])
}

pub fn handle_incomplete_html_tag(text: &[u16]) -> Vec<u16> {
    let last_gt = text.iter().rposition(|unit| *unit == b'>' as u16);
    let search_start = last_gt.map_or(0, |index| index + 1);
    let Some(match_index) = (search_start..text.len())
        .find(|index| text[*index] == b'<' as u16 && starts_tag(text, *index))
    else {
        return text.to_vec();
    };

    let scan = Scan::new(text);
    let check_math = has_math_delimiters(text);
    for index in match_index..text.len() {
        if text[index] != b'<' as u16 || !starts_tag(text, index) {
            continue;
        }
        if is_inside_code_block(&scan, index) {
            continue;
        }
        if check_math && in_math_at(&scan, index, true) {
            continue;
        }
        let end = js_trim_end(&text[..index]);
        return text[..end].to_vec();
    }

    text.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remend(text: &str) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&handle_incomplete_html_tag(&units)).unwrap()
    }

    #[test]
    fn strips_a_trailing_tag() {
        assert_eq!(remend("text <custom"), "text");
        assert_eq!(remend("text <custom attr=\"x"), "text");
    }

    #[test]
    fn keeps_a_complete_tag() {
        assert_eq!(remend("text <b>x</b>"), "text <b>x</b>");
    }
}
