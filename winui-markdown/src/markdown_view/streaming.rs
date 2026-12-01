//! Streaming-text completion and stable-prefix tracking for `MarkdownView`.
//!
//! remend closes delimiters that a token-streaming producer has not emitted yet. The
//! stable-prefix tracker is deliberately conservative: it only freezes top-level blocks
//! whose meaning cannot depend on later block syntax or document-wide definitions.

use remend_utf16::{LinkMode, RemendOptions, remend_with_options};
use std::ops::Deref;
use std::sync::Arc;

/// Completion is skipped for a large unstable tail. Remend's cost grows with the
/// suffix size, and blocking the UI for seconds to close a code fence in a multi-MB
/// stream is worse than briefly showing the raw tail. Lengths are UTF-16 code units.
const MAX_REMEND_SUFFIX: usize = 64 * 1024;
/// A full remend is only attempted for reasonably small sources. This also covers
/// documents with global dependencies, where incremental completion is unavailable.
const MAX_FULL_REMEND_SOURCE: usize = 1024 * 1024;
/// Verifying a newly stable prefix calls remend on the whole fragment. Large fragments
/// are left mutable instead, so a multi-MB document does not freeze the UI to prove that
/// a section boundary is complete.
const MAX_PREFIX_COMPLETE: usize = 64 * 1024;

fn remend_options() -> RemendOptions {
    RemendOptions {
        link_mode: LinkMode::TextOnly,
        ..RemendOptions::default()
    }
}

#[cfg(test)]
pub(crate) fn complete(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16(&remend_with_options(&units, &remend_options()))
        .expect("valid input produces valid output")
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StreamUpdate {
    pub previous_stable_len: usize,
    pub previous_stable_blocks: usize,
    pub stable_len: usize,
}

/// A raw snapshot of the stream buffer or a remended owned buffer.
#[derive(Clone)]
pub(crate) enum SourceText {
    Raw(Arc<Vec<u16>>),
    Wide(Arc<Vec<u16>>),
}

impl Deref for SourceText {
    type Target = [u16];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Raw(text) => text,
            Self::Wide(text) => text,
        }
    }
}

impl SourceText {
    pub(crate) fn empty() -> Self {
        Self::Wide(Arc::new(Vec::new()))
    }

    pub(crate) fn snapshot(&self) -> Self {
        match self {
            Self::Raw(text) => Self::Wide(Arc::new(text.as_slice().to_vec())),
            Self::Wide(text) => Self::Wide(Arc::new(text.as_slice().to_vec())),
        }
    }

    #[cfg(test)]
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Raw(left), Self::Raw(right)) => Arc::ptr_eq(left, right),
            (Self::Wide(left), Self::Wide(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

#[derive(Default)]
pub(crate) struct StreamState {
    stable_prefix_len: usize,
    stable_blocks: usize,
    /// Completed source for one stream revision.
    completed: Option<(u64, SourceText)>,
}

/// remend operates directly on UTF-16 code units. The frozen prefix never crosses
/// this adapter, and no lossy UTF-8 round trip happens here.
fn complete_wide(text: &[u16]) -> Vec<u16> {
    remend_with_options(text, &remend_options())
}

fn fragment_is_complete(fragment: &[u16]) -> bool {
    complete_wide(fragment) == fragment
}

impl StreamState {
    /// Returns the completed source for `revision`.
    pub fn completed_source(&mut self, raw_source: &Arc<Vec<u16>>, revision: u64) -> SourceText {
        if let Some((cached_revision, source)) = &self.completed
            && *cached_revision == revision
        {
            return source.clone();
        }
        let previous = self.completed.take();
        let suffix_len = raw_source.len().saturating_sub(self.stable_prefix_len);
        let source = if suffix_len > MAX_REMEND_SUFFIX {
            // Keep large streams responsive: remending the whole unstable suffix can
            // block the UI for seconds. The final complete source is parsed as-is; an
            // unfinished fence at a chunk boundary only affects the transient preview.
            SourceText::Raw(Arc::clone(raw_source))
        } else if self.stable_prefix_len > 0
            && let Some(suffix) = self.complete_suffix(raw_source)
        {
            let mut buffer = match previous {
                Some((_, SourceText::Wide(buffer))) => buffer,
                _ => Arc::new(Vec::new()),
            };
            let stable_len = self.stable_prefix_len;
            let units = Arc::make_mut(&mut buffer);
            if units.len() >= stable_len {
                units.truncate(stable_len);
            } else {
                units.clear();
                units.extend_from_slice(&raw_source[..stable_len]);
            }
            units.extend_from_slice(&suffix);
            SourceText::Wide(buffer)
        } else if raw_source.len() > MAX_FULL_REMEND_SOURCE {
            SourceText::Raw(Arc::clone(raw_source))
        } else {
            SourceText::Wide(Arc::new(complete_wide(raw_source)))
        };
        self.completed = Some((revision, source.clone()));
        source
    }

    fn complete_suffix(&self, raw_source: &[u16]) -> Option<Vec<u16>> {
        let stable_len = self.stable_prefix_len;
        if stable_len == 0 {
            return None;
        }
        let suffix = raw_source.get(stable_len..)?;
        if has_global_dependencies_wide(suffix) {
            return None;
        }
        Some(complete_wide(suffix))
    }

    /// Streaming input is append-only; the frozen prefix is trusted.
    pub fn prepare(&self, raw_source: &[u16], completed_source: &[u16]) -> Option<StreamUpdate> {
        let (previous_stable_len, previous_stable_blocks) = if self.stable_prefix_len > 0 {
            raw_source.get(..self.stable_prefix_len)?;
            (self.stable_prefix_len, self.stable_blocks)
        } else {
            (0, 0)
        };

        if previous_stable_len > 0 {
            let suffix = completed_source.get(previous_stable_len..)?;
            if has_global_dependencies_wide(suffix) {
                return None;
            }
        }
        let mut stable_len = if previous_stable_len == 0 {
            stable_prefix_len_wide(completed_source)
        } else {
            stable_prefix_len_from_wide(completed_source, previous_stable_len)
        };
        if stable_len < previous_stable_len || stable_len > raw_source.len() {
            stable_len = previous_stable_len;
        }
        if stable_len > previous_stable_len {
            let fragment = raw_source.get(previous_stable_len..stable_len)?;
            if fragment.len() > MAX_PREFIX_COMPLETE {
                // The scanner only reports a boundary outside fences and container
                // continuations. Verifying a multi-64-KiB fragment with remend here
                // would block the UI, and refusing it would freeze the stable prefix at
                // this point forever. Accept the structural boundary so later chunks can
                // still use incremental parsing.
            } else if !fragment_is_complete(fragment) {
                stable_len = previous_stable_len;
            }
        }

        Some(StreamUpdate {
            previous_stable_len,
            previous_stable_blocks,
            stable_len,
        })
    }

    #[cfg(test)]
    pub fn complete_incremental(&self, raw_source: &[u16]) -> Option<Vec<u16>> {
        let stable_len = self.stable_prefix_len;
        if stable_len == 0 {
            return None;
        }
        let prefix = raw_source.get(..stable_len)?;
        let suffix = self.complete_suffix(raw_source)?;
        let mut completed = Vec::with_capacity(stable_len + suffix.len());
        completed.extend_from_slice(prefix);
        completed.extend_from_slice(&suffix);
        Some(completed)
    }

    pub(crate) fn stable_prefix_len(&self) -> usize {
        self.stable_prefix_len
    }

    pub fn commit(&mut self, stable_len: usize, stable_blocks: usize) {
        self.stable_prefix_len = stable_len;
        self.stable_blocks = stable_blocks;
    }

    pub fn reset(&mut self) {
        self.stable_prefix_len = 0;
        self.stable_blocks = 0;
    }

    pub fn forget_completed(&mut self) {
        self.completed = None;
    }
}

#[derive(Clone, Copy)]
struct Fence {
    marker: u16,
    length: usize,
}

fn ascii(byte: u8) -> u16 {
    u16::from(byte)
}

fn ascii_eq(text: &[u16], pattern: &str) -> bool {
    text.iter().copied().eq(pattern.encode_utf16())
}

fn ascii_starts_with(text: &[u16], pattern: &str) -> bool {
    text.len() >= pattern.len()
        && text[..pattern.len()]
            .iter()
            .copied()
            .eq(pattern.encode_utf16())
}

fn ascii_contains(text: &[u16], byte: u8) -> bool {
    text.contains(&ascii(byte))
}

fn ascii_pair_contains(text: &[u16], first: u8, second: u8) -> bool {
    text.windows(2)
        .any(|pair| pair[0] == ascii(first) && pair[1] == ascii(second))
}

#[cfg(test)]
pub(crate) fn stable_prefix_len(text: &str) -> usize {
    let units: Vec<u16> = text.encode_utf16().collect();
    stable_prefix_len_wide(&units)
}

/// Returns the UTF-16 offset after the last confirmed top-level block boundary.
pub(crate) fn stable_prefix_len_wide(text: &[u16]) -> usize {
    if has_global_dependencies_wide(text) || has_frontmatter_wide(text) {
        return 0;
    }
    scan_stable_prefix_wide(text)
}

/// Scans only the suffix after a previously verified blank-line boundary.
fn stable_prefix_len_from_wide(text: &[u16], start: usize) -> usize {
    let Some(suffix) = text.get(start..) else {
        return 0;
    };
    if has_global_dependencies_wide(suffix) {
        return 0;
    }
    start + scan_stable_prefix_wide(suffix)
}

fn scan_stable_prefix_wide(text: &[u16]) -> usize {
    let mut line_start = 0;
    let mut index = 0;
    let mut stable_len = 0;
    // End of the most recent blank line. It is only a candidate until the next
    // non-blank line proves that no list/quote container continues across it.
    let mut candidate = None;
    let mut fence: Option<Fence> = None;

    while index < text.len() {
        if text[index] != ascii(b'\r') && text[index] != ascii(b'\n') {
            index += 1;
            continue;
        }

        let line = &text[line_start..index];
        let mut line_end = index + 1;
        if text[index] == ascii(b'\r') && text.get(line_end) == Some(&ascii(b'\n')) {
            line_end += 1;
        }

        if let Some(open) = fence {
            if is_closing_fence_wide(line, open) {
                fence = None;
            }
        } else if is_blank_line_wide(line) {
            candidate = Some(line_end);
        } else {
            // Only the first non-blank line after a blank can confirm it. An indented or
            // quoted line may continue a container across that blank; later lines can
            // still be lazy continuations of a paragraph inside the container.
            if let Some(boundary) = candidate.take()
                && confirms_stable_boundary_wide(line)
            {
                stable_len = boundary;
            }
            // HTML blocks, display math and container directives can span blank lines,
            // so no later blank can be trusted once one starts.
            if has_block_wide_delimiter_wide(line) {
                break;
            }
            if let Some(open) = opening_fence_wide(line) {
                fence = Some(open);
            }
        }

        line_start = line_end;
        index = line_end;
    }

    // The final line has no newline yet, but it can still prove that a container ended.
    // If it is whitespace-only it is an unfinished blank line; keep the candidate pending.
    if line_start < text.len() && fence.is_none() {
        let line = &text[line_start..];
        if !is_blank_line_wide(line)
            && let Some(boundary) = candidate
            && confirms_stable_boundary_wide(line)
        {
            stable_len = boundary;
        }
    }

    stable_len
}

fn confirms_stable_boundary_wide(line: &[u16]) -> bool {
    let Some(first) = line.first() else {
        return false;
    };
    if *first == ascii(b' ') || *first == ascii(b'\t') {
        return false;
    }
    !ascii_starts_with(line, ">") && !is_list_marker_wide(line)
}

fn has_block_wide_delimiter_wide(line: &[u16]) -> bool {
    let trimmed = line
        .iter()
        .position(|unit| *unit != ascii(b' ') && *unit != ascii(b'\t'))
        .map_or(&[][..], |index| &line[index..]);
    ascii_contains(line, b'<')
        || ascii_contains(line, b'$')
        || ascii_pair_contains(line, b'\\', b'[')
        || ascii_pair_contains(line, b'\\', b'(')
        || ascii_starts_with(trimmed, ":::")
}

fn opening_fence_wide(line: &[u16]) -> Option<Fence> {
    let indent = line.iter().take_while(|unit| **unit == ascii(b' ')).count();
    if indent > 3 || indent == line.len() {
        return None;
    }
    let marker = line[indent];
    if marker != ascii(b'`') && marker != ascii(b'~') {
        return None;
    }
    let length = line[indent..]
        .iter()
        .take_while(|unit| **unit == marker)
        .count();
    if length < 3 {
        return None;
    }
    let info = &line[indent + length..];
    if marker == ascii(b'`') && info.contains(&ascii(b'`')) {
        return None;
    }
    Some(Fence { marker, length })
}

fn is_closing_fence_wide(line: &[u16], fence: Fence) -> bool {
    let indent = line.iter().take_while(|unit| **unit == ascii(b' ')).count();
    if indent > 3 || line.get(indent) != Some(&fence.marker) {
        return false;
    }
    let length = line[indent..]
        .iter()
        .take_while(|unit| **unit == fence.marker)
        .count();
    length >= fence.length
        && line[indent + length..]
            .iter()
            .all(|unit| *unit == ascii(b' ') || *unit == ascii(b'\t'))
}

fn is_blank_line_wide(line: &[u16]) -> bool {
    line.iter()
        .all(|unit| *unit == ascii(b' ') || *unit == ascii(b'\t'))
}

fn is_list_marker_wide(line: &[u16]) -> bool {
    if line
        .first()
        .is_some_and(|unit| matches!(*unit, 0x2D | 0x2B | 0x2A))
    {
        return line.len() == 1
            || line
                .get(1)
                .is_some_and(|unit| *unit == ascii(b' ') || *unit == ascii(b'\t'));
    }
    let digits = line
        .iter()
        .take_while(|unit| (b'0' as u16..=b'9' as u16).contains(*unit))
        .count();
    digits > 0
        && line
            .get(digits)
            .is_some_and(|unit| matches!(*unit, 0x2E | 0x29))
        && (line.len() == digits + 1
            || line
                .get(digits + 1)
                .is_some_and(|unit| *unit == ascii(b' ') || *unit == ascii(b'\t')))
}

fn has_frontmatter_wide(text: &[u16]) -> bool {
    let first = text
        .split(|unit| *unit == ascii(b'\r') || *unit == ascii(b'\n'))
        .next()
        .unwrap_or_default();
    ascii_eq(first, "---") || ascii_eq(first, "+++")
}

fn has_global_dependencies_wide(text: &[u16]) -> bool {
    text.split(|unit| *unit == ascii(b'\r') || *unit == ascii(b'\n'))
        .any(|line| ascii_contains(line, b'[') && ascii_pair_contains(line, b']', b':'))
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PREFIX_COMPLETE, SourceText, StreamState, complete, stable_prefix_len,
        stable_prefix_len_wide,
    };
    use std::sync::Arc;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn lossy(text: &[u16]) -> String {
        String::from_utf16_lossy(text)
    }

    fn raw(text: &str) -> Arc<Vec<u16>> {
        Arc::new(wide(text))
    }

    #[test]
    fn wide_prefix_offsets_count_utf16_units() {
        let source = "标题😀

正文";
        let units = wide(source);
        assert_eq!(
            stable_prefix_len_wide(&units),
            "标题😀

"
            .encode_utf16()
            .count()
        );
    }

    #[test]
    fn stream_state_preserves_surrogate_pairs() {
        let mut state = StreamState::default();
        let raw = "😀 first

second";
        let completed = complete(raw);
        let update = state.prepare(&wide(raw), &wide(&completed)).unwrap();
        let prefix_len = "😀 first

"
        .encode_utf16()
        .count();
        assert_eq!(update.stable_len, prefix_len);
        state.commit(update.stable_len, 1);

        let raw2 = "😀 first

second more";
        let incremental = state.complete_incremental(&wide(raw2)).unwrap();
        assert_eq!(lossy(&incremental), complete(raw2));
    }

    #[test]
    fn completed_source_is_reused_until_the_stream_changes() {
        let mut state = StreamState::default();
        let raw_source = raw("first\n\nsecond");
        let first = state.completed_source(&raw_source, 1);
        let second = state.completed_source(&raw_source, 1);
        assert!(first.ptr_eq(&second));

        let third = state.completed_source(&raw("first\n\nthird"), 2);
        assert!(!first.ptr_eq(&third));
        assert_eq!(lossy(&third), complete("first\n\nthird"));
    }

    #[test]
    fn completed_remend_buffer_is_reused_across_revisions() {
        let mut state = StreamState::default();
        let first = state.completed_source(&raw("first\n\nsecond"), 1);
        let SourceText::Wide(first_buffer) = &first else {
            panic!("a remended source owns a buffer");
        };
        let first_ptr = Arc::as_ptr(first_buffer);
        drop(first);
        state.commit(7, 1);

        let second = state.completed_source(&raw("first\n\nsecond more"), 2);
        let SourceText::Wide(second_buffer) = &second else {
            panic!("a remended source owns a buffer");
        };
        assert_eq!(
            Arc::as_ptr(second_buffer),
            first_ptr,
            "the completed buffer should be reused instead of copying the stable prefix"
        );
        assert_eq!(lossy(&second), "first\n\nsecond more");
    }

    #[test]
    fn very_large_unstable_suffix_skips_remend() {
        let mut state = StreamState::default();
        let text = format!("```text\n{}", "x".repeat(70 * 1024));
        let raw = raw(&text);
        let source = state.completed_source(&raw, 1);
        assert_eq!(lossy(&source), text);
        let SourceText::Raw(source_arc) = &source else {
            panic!("an unchanged large suffix must share the stream buffer");
        };
        assert!(Arc::ptr_eq(source_arc, &raw));
    }

    #[test]
    fn closes_incomplete_emphasis_and_code() {
        let completed = complete("A **partially streamed response");
        assert!(completed.starts_with("A **partially streamed response"));
        assert!(completed.ends_with("**"), "{completed}");

        let completed = complete("An `unfinished code span");
        assert!(completed.ends_with('`'), "{completed}");
    }

    #[test]
    fn linked_image_streaming_keeps_the_badge_alt_text() {
        let completed = complete("[![WinUI 3](https://img.shields.io/badge/");
        assert_eq!(
            completed, "![WinUI 3](streamdown:incomplete-image)",
            "an incomplete linked image must not leak the outer '['"
        );

        let source = "[![WinUI 3](https://img.shields.io/badge/WinUI-3-0.svg";
        for end in 0..=source.len() {
            if !source.is_char_boundary(end) {
                continue;
            }
            let completed = complete(&source[..end]);
            assert!(
                !completed.starts_with('['),
                "prefix {:?} leaked the outer bracket: {completed:?}",
                &source[..end]
            );
        }
    }

    #[test]
    fn complete_text_is_unchanged() {
        let text = "# Finished\n\nA **complete** paragraph.\n";
        assert_eq!(complete(text), text);
    }

    #[test]
    fn stable_prefix_ends_after_a_blank_line() {
        assert_eq!(stable_prefix_len("first\n\nsecond"), 7);
        assert_eq!(stable_prefix_len("first\r\rsecond"), 7);
        assert_eq!(stable_prefix_len("first\r\n\r\nsecond"), 9);
    }

    #[test]
    fn a_trailing_blank_line_is_not_stable_until_content_follows() {
        assert_eq!(stable_prefix_len("first\n\n"), 0);
        assert_eq!(stable_prefix_len("first\n\nsecond"), 7);
    }

    #[test]
    fn stable_prefix_ignores_blank_lines_inside_fences() {
        assert_eq!(stable_prefix_len("before\n\n```text\na\n\n"), 8);
        assert_eq!(stable_prefix_len("before\n\n```text\na\n\n```\n\nnext"), 24);
    }

    #[test]
    fn a_block_larger_than_the_completion_limit_still_becomes_stable() {
        let mut source = String::from("```text\n");
        for _ in 0..2000 {
            source.push_str("0123456789012345678901234567890123456789\n");
        }
        source.push_str("```\n\nnext\n");
        let units: Vec<u16> = source.encode_utf16().collect();
        let state = StreamState::default();
        let update = state.prepare(&units, &units).expect("a stream update");
        assert!(update.stable_len > MAX_PREFIX_COMPLETE);
        assert!(update.stable_len <= units.len());
    }

    #[test]
    fn containers_become_stable_after_a_following_top_level_line() {
        assert_eq!(stable_prefix_len("before\n\n> quote\n\nnext"), 17);
        assert_eq!(stable_prefix_len("before\n\n- item\n\nnext"), 16);
        assert_eq!(stable_prefix_len("before\n\n    code\n\nnext"), 18);
        assert_eq!(stable_prefix_len("before\n\n| a | b |\n| - | - |\n"), 8);
        assert_eq!(
            stable_prefix_len("before\n\n| a | b |\n| - | - |\n\nnext"),
            29
        );
    }

    #[test]
    fn sibling_list_items_do_not_confirm_a_blank_line() {
        // The two items must stay in one mutable list block; freezing between them would
        // render two tight lists instead of one.
        assert_eq!(stable_prefix_len("- a\n\n- b\n\nnext"), 10);
        assert_eq!(stable_prefix_len("1. a\n\n2. b\n\nnext"), 12);
    }

    #[test]
    fn quote_paragraphs_do_not_confirm_a_blank_line() {
        assert_eq!(stable_prefix_len("> a\n\n> b\n\nnext"), 10);
    }

    #[test]
    fn lazy_continuation_does_not_confirm_a_blank_line() {
        let source = "- item\n\n  continued\nlazy\n\nnext";
        assert_eq!(stable_prefix_len(source), 26);
    }

    #[test]
    fn container_blocks_stop_prefix_reuse() {
        assert_eq!(stable_prefix_len("before\n\n<div>html</div>\n\nnext"), 8);
        assert_eq!(stable_prefix_len("before\n\n$$x$$\n\nnext"), 8);
    }

    #[test]
    fn global_definitions_disable_prefix_reuse() {
        assert_eq!(
            stable_prefix_len("[link]\n\n[label]: https://example.com\n"),
            0
        );
        assert_eq!(stable_prefix_len("[^note]\n\n[^note]: footnote\n"), 0);
    }

    #[test]
    fn nested_reference_definitions_disable_prefix_reuse() {
        for source in [
            "first\n\n> [label]: https://example.com\n",
            "first\n\n- [label]: https://example.com\n",
        ] {
            assert_eq!(stable_prefix_len(source), 0);
        }
    }

    #[test]
    fn frontmatter_disables_prefix_reuse() {
        assert_eq!(stable_prefix_len("---\ntitle: x\n---\n\nbody"), 0);
        assert_eq!(stable_prefix_len("+++\ntitle = 'x'\n+++\n\nbody"), 0);
    }

    #[test]
    fn stream_state_reuses_stable_prefix_for_appended_text() {
        let mut state = StreamState::default();
        let raw1 = wide("first\n\nsec");
        let completed1 = raw1.clone();
        let first = state.prepare(&raw1, &completed1).unwrap();
        assert_eq!(first.previous_stable_len, 0);
        state.commit(first.stable_len, 1);

        let raw2 = wide("first\n\nsecond");
        let completed2 = raw2.clone();
        let second = state.prepare(&raw2, &completed2).unwrap();
        assert_eq!(second.previous_stable_len, 7);
        assert_eq!(second.previous_stable_blocks, 1);
    }

    #[test]
    fn incremental_completion_matches_full_completion() {
        let mut state = StreamState::default();
        let raw1 = wide("first\n\nsecond");
        let completed1 = wide(&complete("first\n\nsecond"));
        let first = state.prepare(&raw1, &completed1).unwrap();
        assert_eq!(first.stable_len, 7);
        state.commit(first.stable_len, 1);

        let raw2 = "first\n\nsecond **unfinished";
        let incremental = state.complete_incremental(&wide(raw2)).unwrap();
        assert_eq!(lossy(&incremental), complete(raw2));
    }

    #[test]
    fn a_late_reference_definition_invalidates_the_frozen_prefix() {
        let mut state = StreamState::default();
        let raw1 = wide("first\n\nsecond");
        let completed1 = wide(&complete("first\n\nsecond"));
        let first = state.prepare(&raw1, &completed1).unwrap();
        state.commit(first.stable_len, 1);

        let raw2 = "first\n\nsecond\n\n[label]: https://example.com";
        assert!(state.complete_incremental(&wide(raw2)).is_none());
        assert!(state.prepare(&wide(raw2), &wide(&complete(raw2))).is_none());
    }

    #[test]
    fn appended_text_keeps_prefix_reuse() {
        let mut state = StreamState::default();
        let raw1 = wide("first\n\nold tail");
        let completed1 = wide(&complete("first\n\nold tail"));
        let first = state.prepare(&raw1, &completed1).unwrap();
        state.commit(first.stable_len, 1);

        let raw2 = "first\n\nold tail and appended text";
        let incremental = state.complete_incremental(&wide(raw2)).unwrap();
        assert_eq!(lossy(&incremental), complete(raw2));
        let second = state.prepare(&wide(raw2), &incremental).unwrap();
        assert_eq!(second.previous_stable_len, first.stable_len);
        assert_eq!(second.previous_stable_blocks, 1);
    }

    #[test]
    fn stream_state_freezes_a_list_once_it_closes() {
        let mut state = StreamState::default();
        let raw1 = "Intro\n\n- one\n\n- two\n\nAfter";
        let completed1 = complete(raw1);
        let first = state.prepare(&wide(raw1), &wide(&completed1)).unwrap();
        let list_end = "Intro\n\n- one\n\n- two\n\n".len();
        assert_eq!(first.stable_len, list_end);
        state.commit(first.stable_len, 2);

        let raw2 = "Intro\n\n- one\n\n- two\n\nAfter more";
        let incremental = state.complete_incremental(&wide(raw2)).unwrap();
        assert_eq!(lossy(&incremental), complete(raw2));
        let second = state.prepare(&wide(raw2), &incremental).unwrap();
        assert_eq!(second.previous_stable_len, list_end);
        assert_eq!(second.stable_len, list_end);
    }

    #[test]
    fn incremental_completion_matches_a_full_completion_for_each_prefix() {
        for source in [
            "Intro\n\n- one\n\n- two\n\nAfter",
            "> a\n> b\n\n> c\n\nAfter",
            "| a | b |\n| - | - |\n\nAfter",
            "```rust\nfn main() {}\n```\n\nAfter",
            "Text **bold** and `code`\n\nNext",
            "- item\n\n  continued\nlazy\n\nAfter",
        ] {
            let mut state = StreamState::default();
            let units = wide(source);
            for end in 0..=units.len() {
                let raw = &units[..end];
                let raw_text = lossy(raw);
                let full = complete(&raw_text);
                let incremental = state
                    .complete_incremental(raw)
                    .map(|units| lossy(&units))
                    .unwrap_or_else(|| full.clone());
                assert_eq!(incremental, full, "prefix {raw_text:?}");
                match state.prepare(raw, &wide(&incremental)) {
                    Some(update) => state.commit(update.stable_len, 0),
                    None => state.reset(),
                }
            }
        }
    }
}
