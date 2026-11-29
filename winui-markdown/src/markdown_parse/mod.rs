//! The markdown syntax layer shared by every renderer in the component.
//!
//! [`md4c`] parses the document and decodes its detail structures (entities included);
//! renderers implement [`Sink`] to receive the callback stream. The dialect is CommonMark
//! plus the GFM extensions md4c provides: tables, task lists, strikethrough, permissive
//! autolinks, admonitions, footnotes, wikilinks, sub/superscript, LaTeX math and
//! `==highlight==`.
//!
//! Keeping the parser here means the XAML `MarkdownTextBlock` and the Direct2D
//! `MarkdownView` see exactly the same document, down to entity decoding and the leading
//! metadata block that neither control renders.

pub(crate) mod entities;
pub(crate) mod md4c;

pub(crate) use md4c::{
    AdmonitionKind, Block, BlockKind, Sink, Span, SpanKind, TextAlign, TextKind,
};

/// Parses `text` with the component's dialect and reports every callback to `sink`.
/// Production controls parse UTF-16 directly; this is the UTF-8 test fixture path.
#[cfg(test)]
pub(crate) fn parse(text: &str, sink: &mut dyn Sink) {
    md4c::parse(text, sink);
}

/// Parses UTF-16 text directly, without converting the source to UTF-8 first.
pub(crate) fn parse_wide(text: &[u16], sink: &mut dyn Sink) {
    md4c::parse_wide(text, sink);
}

/// Parses a range of an HSTRING while letting the sink retain shared text ranges.
pub(crate) fn parse_hstring(
    source: &windows_core::HSTRING,
    start: usize,
    len: usize,
    sink: &mut dyn Sink,
) {
    md4c::parse_hstring(source, start, len, sink);
}

/// The document's leading metadata block is not rendered (both controls ignore it). md4c
/// has no metadata blocks, so the block is cut before parsing: `---` … `---`/`...` (YAML
/// style) or `+++` … `+++`.
#[cfg(test)]
pub(crate) fn strip_metadata(text: &str) -> &str {
    let first_end = text.find('\n').map(|index| index + 1).unwrap_or(text.len());
    let first = text[..first_end].trim_end_matches(['\r', '\n']);
    let closers: &[&str] = match first {
        "---" => &["---", "..."],
        "+++" => &["+++"],
        _ => return text,
    };
    let mut position = first_end;
    for line in text[first_end..].split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        position += line.len();
        if closers.contains(&trimmed) {
            return &text[position..];
        }
    }
    text
}

fn trim_wide_line_end(line: &[u16]) -> &[u16] {
    let mut end = line.len();
    while end > 0 && matches!(line[end - 1], 0x0A | 0x0D) {
        end -= 1;
    }
    &line[..end]
}

fn wide_ascii_eq(line: &[u16], ascii: &str) -> bool {
    line.iter().copied().eq(ascii.encode_utf16())
}

/// UTF-16 variant of [`strip_metadata`] for an HSTRING source.
pub(crate) fn strip_metadata_wide(text: &[u16]) -> &[u16] {
    let first_end = text
        .iter()
        .position(|unit| *unit == b'\n' as u16)
        .map(|index| index + 1)
        .unwrap_or(text.len());
    let first = trim_wide_line_end(&text[..first_end]);
    let closers: &[&str] = if wide_ascii_eq(first, "---") {
        &["---", "..."]
    } else if wide_ascii_eq(first, "+++") {
        &["+++"]
    } else {
        return text;
    };

    let mut start = first_end;
    while start < text.len() {
        let end = text[start..]
            .iter()
            .position(|unit| *unit == b'\n' as u16)
            .map(|index| start + index + 1)
            .unwrap_or(text.len());
        let line = trim_wide_line_end(&text[start..end]);
        if closers.iter().any(|closer| wide_ascii_eq(line, closer)) {
            return &text[end..];
        }
        start = end;
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{strip_metadata, strip_metadata_wide};

    #[test]
    fn strips_yaml_and_toml_metadata() {
        assert_eq!(strip_metadata("---\ntitle: x\n---\n# h"), "# h");
        assert_eq!(strip_metadata("+++\na = 1\n+++\nbody"), "body");
        assert_eq!(strip_metadata("---\nnot closed"), "---\nnot closed");
        assert_eq!(strip_metadata("# heading"), "# heading");
    }

    #[test]
    fn strips_metadata_from_utf16() {
        let source: Vec<u16> = "---\r\ntitle: x\r\n...\r\n# h \u{1F600}"
            .encode_utf16()
            .collect();
        let remaining: Vec<u16> = strip_metadata_wide(&source).to_vec();
        assert_eq!(
            String::from_utf16_lossy(&remaining),
            "# h \u{1F600}",
            "the UTF-16 metadata block must be removed without converting the source"
        );
    }
}
