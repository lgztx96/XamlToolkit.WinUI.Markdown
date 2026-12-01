//! Single-pass classification of a UTF-16 text into prose and code regions.
//!
//! This is a direct port of `scan.ts`. Unlike the TypeScript version there is
//! no process-global memoized scan: a [`Scan`] borrows one text and owns its
//! lazy masks, so handlers can pass it around without locking or reentrancy.

use crate::text::{
    find_unit, is_ascii_digit, is_ascii_letter, is_js_whitespace, is_punctuation_or_symbol, unit,
};
use std::cell::OnceCell;

pub const REGION_PROSE: u8 = 0;
pub const REGION_FENCE_MARKER: u8 = 1;
pub const REGION_FENCE_INFO: u8 = 2;
pub const REGION_FENCE_BODY: u8 = 3;
pub const REGION_CODE_SPAN: u8 = 4;
pub const REGION_CODE_SPAN_OPEN: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenFence {
    pub char: u16,
    pub length: usize,
    pub list_indent: usize,
    pub quote_depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenSpan {
    pub run_length: usize,
    pub start: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContainerPrefix {
    pub content_start: usize,
    pub list_indent: usize,
    pub quote_depth: usize,
}

pub struct Scan<'a> {
    pub text: &'a [u16],
    pub regions: Vec<u8>,
    pub open_fence: Option<OpenFence>,
    pub open_span: Option<OpenSpan>,
    math_mask: OnceCell<Vec<u8>>,
    math_mask_without_dollar: OnceCell<Vec<u8>>,
    link_url_mask: OnceCell<Vec<u8>>,
    html_tag_mask: OnceCell<Vec<u8>>,
    autolink_mask: OnceCell<Vec<u8>>,
}

impl<'a> Scan<'a> {
    pub fn new(text: &'a [u16]) -> Self {
        let mut regions = vec![REGION_PROSE; text.len()];
        let open_fence = paint_fences(text, &mut regions);
        let open_span = paint_spans(text, &mut regions);
        Self {
            text,
            regions,
            open_fence,
            open_span,
            math_mask: OnceCell::new(),
            math_mask_without_dollar: OnceCell::new(),
            link_url_mask: OnceCell::new(),
            html_tag_mask: OnceCell::new(),
            autolink_mask: OnceCell::new(),
        }
    }
}

fn is_space(unit: u16) -> bool {
    unit == b' ' as u16
}

fn skip_list_marker(text: &[u16], start: usize) -> Option<usize> {
    let mut i = start;
    match unit(text, i) {
        Some(u) if u == b'-' as u16 || u == b'*' as u16 || u == b'+' as u16 => {
            i += 1;
        }
        _ => {
            while i < text.len() && i - start < 9 && is_ascii_digit(text[i]) {
                i += 1;
            }
            if i == start
                || !matches!(unit(text, i), Some(u) if u == b'.' as u16 || u == b')' as u16)
            {
                return None;
            }
            i += 1;
        }
    }
    if is_space(unit(text, i)?) {
        Some(i + 1)
    } else {
        None
    }
}

pub fn skip_container_prefix(text: &[u16], line_start: usize, line_end: usize) -> ContainerPrefix {
    let mut quote_depth = 0;
    let mut after_quotes = line_start;
    let mut starts_item = false;
    let mut i = line_start;
    loop {
        while i < line_end && is_space(text[i]) {
            i += 1;
        }
        if unit(text, i) == Some(b'>' as u16) {
            quote_depth += 1;
            i += if unit(text, i + 1) == Some(b' ' as u16) {
                2
            } else {
                1
            };
            after_quotes = i;
            starts_item = false;
            continue;
        }
        let after_marker = if i < line_end {
            skip_list_marker(text, i)
        } else {
            None
        };
        let Some(after_marker) = after_marker else {
            return ContainerPrefix {
                content_start: i,
                list_indent: if starts_item { i - after_quotes } else { 0 },
                quote_depth,
            };
        };
        i = after_marker;
        starts_item = true;
    }
}

fn skip_quote_markers(
    text: &[u16],
    line_start: usize,
    line_end: usize,
    depth: usize,
) -> Option<usize> {
    let mut i = line_start;
    for _ in 0..depth {
        while i < line_end && is_space(text[i]) {
            i += 1;
        }
        if unit(text, i) != Some(b'>' as u16) {
            return None;
        }
        i += 1;
        if unit(text, i) == Some(b' ' as u16) {
            i += 1;
        }
    }
    Some(i)
}

fn paint_fence_opener(
    regions: &mut [u8],
    line_start: usize,
    line_end: usize,
    marker_start: usize,
    marker_length: usize,
) {
    let marker_end = marker_start + marker_length;
    for region in &mut regions[marker_start..marker_end] {
        *region = REGION_FENCE_MARKER;
    }
    let end = (line_end + 1).min(regions.len());
    for region in &mut regions[marker_end..end] {
        *region = REGION_FENCE_INFO;
    }
    let _ = line_start;
}

fn is_fence_closer(text: &[u16], content_start: usize, line_end: usize, fence: OpenFence) -> bool {
    let mut i = content_start;
    while i < line_end && is_space(text[i]) {
        i += 1;
    }
    let mut run_length = 0;
    while i < line_end && text[i] == fence.char {
        i += 1;
        run_length += 1;
    }
    if run_length < fence.length {
        return false;
    }
    while i < line_end {
        if !matches!(text[i], u if u == b' ' as u16 || u == b'\t' as u16 || u == b'\r' as u16) {
            return false;
        }
        i += 1;
    }
    true
}

fn open_fence_at(
    text: &[u16],
    regions: &mut [u8],
    line_start: usize,
    line_end: usize,
) -> Option<OpenFence> {
    let content_end = if line_end > line_start && text[line_end - 1] == b'\r' as u16 {
        line_end - 1
    } else {
        line_end
    };
    let prefix = skip_container_prefix(text, line_start, content_end);
    let content = text.get(prefix.content_start..content_end)?;
    let marker = *content.first()?;
    if marker != b'`' as u16 && marker != b'~' as u16 {
        return None;
    }
    let length = content.iter().take_while(|unit| **unit == marker).count();
    if length < 3 {
        return None;
    }
    let info = &content[length..];
    if marker == b'`' as u16 && info.contains(&(b'`' as u16)) {
        return None;
    }
    paint_fence_opener(regions, line_start, line_end, prefix.content_start, length);
    Some(OpenFence {
        char: marker,
        length,
        list_indent: prefix.list_indent,
        quote_depth: prefix.quote_depth,
    })
}

fn fence_content_start(
    text: &[u16],
    line_start: usize,
    line_end: usize,
    fence: OpenFence,
) -> Option<usize> {
    let content_start = skip_quote_markers(text, line_start, line_end, fence.quote_depth)?;
    if fence.list_indent == 0 {
        return Some(content_start);
    }
    let mut i = content_start;
    while i < line_end && is_space(text[i]) {
        i += 1;
    }
    let blank = i == line_end || (text[i] == b'\r' as u16 && line_end == i + 1);
    if blank || i - content_start >= fence.list_indent {
        Some(content_start)
    } else {
        None
    }
}

fn paint_fences(text: &[u16], regions: &mut [u8]) -> Option<OpenFence> {
    let n = text.len();
    let mut open_fence = None;
    let mut line_start = 0;

    while line_start < n {
        let line_end = find_unit(text, line_start, b'\n' as u16).unwrap_or(n);
        let content_start =
            open_fence.and_then(|fence| fence_content_start(text, line_start, line_end, fence));

        if open_fence.is_some() && content_start.is_none() {
            open_fence = None;
        }

        if open_fence.is_none() {
            open_fence = open_fence_at(text, regions, line_start, line_end);
        } else if let (Some(fence), Some(content_start)) = (open_fence, content_start) {
            if is_fence_closer(text, content_start, line_end, fence) {
                for region in &mut regions[line_start..line_end] {
                    *region = REGION_FENCE_MARKER;
                }
                open_fence = None;
            } else {
                let end = (line_end + 1).min(n);
                for region in &mut regions[line_start..end] {
                    *region = REGION_FENCE_BODY;
                }
            }
        }

        line_start = line_end + 1;
    }

    open_fence
}

fn measure_backtick_run(text: &[u16], start: usize) -> usize {
    let mut end = start + 1;
    while end < text.len() && text[end] == b'`' as u16 {
        end += 1;
    }
    end
}

fn is_paragraph_break_at(text: &[u16], newline_index: usize) -> bool {
    let mut i = newline_index + 1;
    while i < text.len()
        && matches!(text[i], u if u == b' ' as u16 || u == b'\t' as u16 || u == b'\r' as u16)
    {
        i += 1;
    }
    i < text.len() && text[i] == b'\n' as u16
}

fn next_span_opener(text: &[u16], regions: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    loop {
        let next = find_unit(text, i, b'`' as u16)?;
        let escaped = next > i && regions[next - 1] == REGION_PROSE && is_escaped(text, next);
        if regions[next] == REGION_PROSE && !escaped {
            return Some(next);
        }
        i = next + 1;
    }
}

fn paint_spans(text: &[u16], regions: &mut [u8]) -> Option<OpenSpan> {
    let n = text.len();
    let mut span_start: Option<usize> = None;
    let mut span_run_length = 0;
    let mut i = 0;

    while i < n {
        if span_start.is_none() {
            let Some(opener) = next_span_opener(text, regions, i) else {
                break;
            };
            let opener_end = measure_backtick_run(text, opener);
            span_start = Some(opener);
            span_run_length = opener_end - opener;
            i = opener_end;
            continue;
        }

        if regions[i] != REGION_PROSE {
            let start = span_start.take().unwrap();
            for region in &mut regions[start..i] {
                *region = REGION_CODE_SPAN_OPEN;
            }
            i += 1;
            continue;
        }
        if text[i] == b'\n' as u16 && is_paragraph_break_at(text, i) {
            span_start = None;
            i += 1;
            continue;
        }
        if text[i] != b'`' as u16 {
            i += 1;
            continue;
        }

        let run_end = measure_backtick_run(text, i);
        if run_end - i == span_run_length {
            let start = span_start.take().unwrap();
            for region in &mut regions[start..run_end] {
                *region = REGION_CODE_SPAN;
            }
        }
        i = run_end;
    }

    span_start.map(|start| {
        for region in &mut regions[start..n] {
            *region = REGION_CODE_SPAN_OPEN;
        }
        OpenSpan {
            start,
            run_length: span_run_length,
        }
    })
}

/// Whether a code construct means a fence or inline span.
pub fn is_code_at(scan: &Scan<'_>, position: usize) -> bool {
    if position >= scan.regions.len() {
        return scan.open_fence.is_some() || scan.open_span.is_some();
    }
    scan.regions[position] != REGION_PROSE
}

/// Whether the position is inside a fenced code block.
pub fn is_fence_at(scan: &Scan<'_>, position: usize) -> bool {
    if position >= scan.regions.len() {
        return scan.open_fence.is_some();
    }
    matches!(
        scan.regions[position],
        REGION_FENCE_MARKER | REGION_FENCE_INFO | REGION_FENCE_BODY
    )
}

pub fn is_complete_span_at(scan: &Scan<'_>, position: usize) -> bool {
    scan.regions.get(position) == Some(&REGION_CODE_SPAN)
}

/// Whether the character at `position` follows an odd run of backslashes.
pub fn is_escaped(text: &[u16], position: usize) -> bool {
    let mut backslashes = 0;
    let mut i = position;
    while i > 0 && text[i - 1] == b'\\' as u16 {
        backslashes += 1;
        i -= 1;
    }
    backslashes % 2 == 1
}

/// Counts non-overlapping double-character pairs (`**`, `~~`, `$$`) in prose.
pub fn count_double_pairs(scan: &Scan<'_>, char: u16) -> usize {
    let text = scan.text;
    let mut count = 0;
    let mut i = 0;
    while let Some(start) = find_pair(text, i, char) {
        let escaped = char != b'$' as u16 && is_escaped(text, start);
        if scan.regions[start] == REGION_PROSE && !escaped {
            count += 1;
            i = start + 2;
        } else {
            i = start + 1;
        }
    }
    count
}

fn find_pair(text: &[u16], from: usize, char: u16) -> Option<usize> {
    let mut i = from;
    while i + 1 < text.len() {
        if text[i] == char && text[i + 1] == char {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MathContext {
    None,
    InlineDollar,
    BlockDollar,
    InlineLatex,
    BlockLatex,
}

impl MathContext {
    fn is_latex(self) -> bool {
        matches!(self, Self::InlineLatex | Self::BlockLatex)
    }
}

fn get_latex_math_context(context: MathContext, next: Option<u16>) -> Option<MathContext> {
    match (context, next) {
        (MathContext::None, Some(u)) if u == b'[' as u16 => Some(MathContext::BlockLatex),
        (MathContext::BlockLatex, Some(u)) if u == b']' as u16 => Some(MathContext::None),
        (MathContext::None, Some(u)) if u == b'(' as u16 => Some(MathContext::InlineLatex),
        (MathContext::InlineLatex, Some(u)) if u == b')' as u16 => Some(MathContext::None),
        _ => None,
    }
}

fn get_dollar_math_context(context: MathContext, is_block: bool) -> MathContext {
    if is_block {
        if context == MathContext::BlockDollar {
            MathContext::None
        } else {
            MathContext::BlockDollar
        }
    } else if context == MathContext::BlockDollar {
        context
    } else if context == MathContext::InlineDollar {
        MathContext::None
    } else {
        MathContext::InlineDollar
    }
}

fn has_math_delimiters(text: &[u16]) -> bool {
    text.contains(&(b'$' as u16))
        || text
            .windows(2)
            .any(|pair| pair == [b'\\' as u16, b'[' as u16] || pair == [b'\\' as u16, b'(' as u16])
}

fn math_delimiter_at(
    text: &[u16],
    index: usize,
    context: MathContext,
    single_dollar: bool,
) -> Option<(MathContext, usize)> {
    let current = text[index];
    let next = unit(text, index + 1);
    if current == b'\\' as u16 {
        if next == Some(b'$' as u16) {
            return Some((context, 2));
        }
        return get_latex_math_context(context, next).map(|context| (context, 2));
    }
    if current == b'$' as u16 && !context.is_latex() {
        let is_block = next == Some(b'$' as u16);
        if !(is_block || single_dollar) {
            return None;
        }
        return Some((
            get_dollar_math_context(context, is_block),
            if is_block { 2 } else { 1 },
        ));
    }
    None
}

fn build_math_mask(scan: &Scan<'_>, single_dollar: bool) -> Vec<u8> {
    let text = scan.text;
    let n = text.len();
    let mut mask = vec![0u8; n];
    let mut context = MathContext::None;
    let mut i = 0;

    while i < n {
        mask[i] = u8::from(context != MathContext::None);
        let delimiter = if scan.regions[i] == REGION_PROSE {
            math_delimiter_at(text, i, context, single_dollar)
        } else {
            None
        };
        let Some((next_context, length)) = delimiter else {
            i += 1;
            continue;
        };
        context = next_context;
        if length == 2 && i + 1 < n {
            mask[i + 1] = u8::from(context != MathContext::None);
        }
        i += length;
    }

    mask
}

/// Whether position is in math. `single_dollar` decides if a lone `$` opens it.
pub fn in_math_at(scan: &Scan<'_>, position: usize, single_dollar: bool) -> bool {
    if position >= scan.text.len() {
        return false;
    }
    let cell = if single_dollar {
        &scan.math_mask
    } else {
        &scan.math_mask_without_dollar
    };
    let mask = cell.get_or_init(|| {
        if has_math_delimiters(scan.text) {
            build_math_mask(scan, single_dollar)
        } else {
            Vec::new()
        }
    });
    mask.get(position) == Some(&1)
}

fn paint_link_url_line(scan: &Scan<'_>, line_start: usize, line_end: usize, mask: &mut [u8]) {
    let text = scan.text;
    let mut closer_follows = vec![0u8; line_end - line_start];
    let mut seen_closer = 0;
    let mut i = line_end;
    while i > line_start {
        i -= 1;
        if text[i] == b')' as u16 && scan.regions[i] == REGION_PROSE {
            seen_closer = 1;
        }
        closer_follows[i - line_start] = seen_closer;
    }

    let mut in_url = false;
    for i in line_start..line_end {
        if in_url && closer_follows[i - line_start] == 1 {
            mask[i] = 1;
        }
        if scan.regions[i] != REGION_PROSE {
            continue;
        }
        if text[i] == b')' as u16 {
            in_url = false;
        } else if text[i] == b'(' as u16 {
            in_url = i > 0 && text[i - 1] == b']' as u16;
        }
    }
}

fn build_link_url_mask(scan: &Scan<'_>) -> Vec<u8> {
    let text = scan.text;
    let n = text.len();
    let mut mask = vec![0u8; n];
    let mut line_start = 0;
    while line_start < n {
        let line_end = find_unit(text, line_start, b'\n' as u16).unwrap_or(n);
        paint_link_url_line(scan, line_start, line_end, &mut mask);
        line_start = line_end + 1;
    }
    mask
}

pub fn in_link_url_at(scan: &Scan<'_>, position: usize) -> bool {
    if position >= scan.text.len() {
        return false;
    }
    let mask = scan.link_url_mask.get_or_init(|| {
        if scan
            .text
            .windows(2)
            .any(|pair| pair == [b']' as u16, b'(' as u16])
        {
            build_link_url_mask(scan)
        } else {
            Vec::new()
        }
    });
    mask.get(position) == Some(&1)
}

fn build_html_tag_mask(scan: &Scan<'_>) -> Vec<u8> {
    let text = scan.text;
    let mut mask = vec![0u8; text.len()];
    let mut in_tag = false;
    for i in 0..text.len() {
        if text[i] == b'\n' as u16 {
            in_tag = false;
            continue;
        }
        mask[i] = u8::from(in_tag);
        if scan.regions[i] != REGION_PROSE {
            continue;
        }
        if text[i] == b'>' as u16 {
            in_tag = false;
        } else if text[i] == b'<' as u16 {
            in_tag =
                unit(text, i + 1).is_some_and(|next| is_ascii_letter(next) || next == b'/' as u16);
        }
    }
    mask
}

pub fn in_html_tag_at(scan: &Scan<'_>, position: usize) -> bool {
    if position >= scan.text.len() {
        return false;
    }
    let mask = scan.html_tag_mask.get_or_init(|| {
        if scan.text.contains(&(b'<' as u16)) {
            build_html_tag_mask(scan)
        } else {
            Vec::new()
        }
    });
    mask.get(position) == Some(&1)
}

const AUTOLINK_TRAIL: &[u8] = b"!\"')*,.:;?_~]";
const WWW_PREVIOUS: &[u8] = b" \t\n\r(*_[]~";

fn is_whitespace_or_punctuation_at(text: &[u16], index: usize) -> bool {
    // micromark tests one UTF-16 code unit here, so an astral code point is
    // two ordinary non-punctuation units rather than one symbol.
    let Some(current) = unit(text, index) else {
        return false;
    };
    if is_js_whitespace(current) {
        return true;
    }
    if (0xD800..=0xDFFF).contains(&current) {
        return false;
    }
    char::from_u32(current as u32).is_some_and(is_punctuation_or_symbol)
}

fn is_domain_char(text: &[u16], index: usize) -> bool {
    let current = text[index];
    is_ascii_letter(current)
        || is_ascii_digit(current)
        || matches!(current, u if u == b'-' as u16 || u == b'.' as u16 || u == b'_' as u16)
        || !is_whitespace_or_punctuation_at(text, index)
}

fn plain_ascii_prefix_at(text: &[u16], start: usize, prefix: &[u8]) -> bool {
    text.len() >= start + prefix.len()
        && text[start..start + prefix.len()]
            .iter()
            .zip(prefix)
            .all(|(unit, byte)| {
                *unit == *byte as u16
                    || (*unit >= b'A' as u16 && *unit <= b'Z' as u16 && *unit + 32 == *byte as u16)
            })
}

fn autolink_prefix_at(text: &[u16], start: usize) -> Option<usize> {
    if plain_ascii_prefix_at(text, start, b"https://") {
        Some(8)
    } else if plain_ascii_prefix_at(text, start, b"http://") {
        Some(7)
    } else if plain_ascii_prefix_at(text, start, b"www.") {
        Some(4)
    } else {
        None
    }
}

fn opens_autolink(text: &[u16], start: usize, prefix_length: usize) -> bool {
    let previous = start.checked_sub(1).and_then(|index| unit(text, index));
    let next = unit(text, start + prefix_length);
    let Some(next) = next else {
        return false;
    };
    if prefix_length != 4 {
        return !previous.is_some_and(is_ascii_letter)
            && next > b' ' as u16
            && next != 0x7F
            && !is_whitespace_or_punctuation_at(text, start + prefix_length);
    }
    if previous.is_none() || previous.is_some_and(|u| u < 0x80 && WWW_PREVIOUS.contains(&(u as u8)))
    {
        return true;
    }
    let mut i = start;
    while i > 0 && matches!(text[i - 1], u if u == b'>' as u16 || u == b' ' as u16) {
        i -= 1;
    }
    previous == Some(b'>' as u16) && (i == 0 || text[i - 1] == b'\n' as u16)
}

fn trim_autolink_trail(text: &[u16], start: usize, end: usize) -> usize {
    let mut i = end;
    while i > start {
        if text[i - 1] == b';' as u16 {
            let mut j = i as isize - 2;
            while j >= start as isize && is_ascii_letter(text[j as usize]) {
                j -= 1;
            }
            if j < i as isize - 2 && j >= start as isize && text[j as usize] == b'&' as u16 {
                i = j as usize;
                continue;
            }
        }
        if text[i - 1] >= 0x80 || !AUTOLINK_TRAIL.contains(&(text[i - 1] as u8)) {
            break;
        }
        i -= 1;
    }
    i
}

fn autolink_end(text: &[u16], from: usize) -> usize {
    let mut i = from;
    while i < text.len() {
        if is_js_whitespace(text[i]) || text[i] == b'<' as u16 {
            return i;
        }
        if text[i] == b']' as u16
            && matches!(unit(text, i + 1), Some(u) if u == b'(' as u16 || u == b'[' as u16)
        {
            return i;
        }
        i += 1;
    }
    text.len()
}

struct AutolinkRun {
    end: Option<usize>,
    trimmed_end: usize,
}

fn measure_autolink(
    text: &[u16],
    domain_start: usize,
    run: &mut AutolinkRun,
) -> (Option<usize>, usize) {
    let mut domain_end = domain_start;
    while domain_end < text.len() && is_domain_char(text, domain_end) {
        domain_end += 1;
    }
    if run.end.is_none_or(|end| domain_end > end) {
        let end = autolink_end(text, domain_end);
        run.end = Some(end);
        run.trimmed_end = trim_autolink_trail(text, domain_start, end);
    }
    let end = domain_start.max(run.trimmed_end);
    let mut dots = 0;
    let mut i = domain_end.min(end);
    while i > domain_start {
        i -= 1;
        if text[i] == b'_' as u16 {
            return (None, i + 1);
        }
        if text[i] == b'.' as u16 {
            dots += 1;
            if dots == 2 {
                break;
            }
        }
    }
    (Some(end), end)
}

fn contains_ascii_ci(text: &[u16], needle: &[u8]) -> bool {
    let mut i = 0;
    while i + needle.len() <= text.len() {
        if plain_ascii_prefix_at(text, i, needle) {
            return true;
        }
        i += 1;
    }
    false
}

fn build_autolink_mask(scan: &Scan<'_>) -> Vec<u8> {
    let text = scan.text;
    let mut mask = vec![0u8; text.len()];
    let mut run = AutolinkRun {
        end: None,
        trimmed_end: 0,
    };
    let mut start = 0;
    while start < text.len() {
        let Some(prefix_length) = autolink_prefix_at(text, start) else {
            start += 1;
            continue;
        };
        let in_prose = matches!(scan.regions[start], REGION_PROSE | REGION_CODE_SPAN_OPEN);
        let mut next = start + prefix_length;
        if in_prose
            && opens_autolink(text, start, prefix_length)
            && !in_html_tag_at(scan, start)
            && !in_link_url_at(scan, start)
        {
            let domain_start = if prefix_length == 4 {
                start
            } else {
                start + prefix_length
            };
            let (end, skip_to) = measure_autolink(text, domain_start, &mut run);
            if let Some(end) = end {
                mask[start..end].fill(1);
            }
            next = next.max(skip_to);
        }
        start = next;
    }
    mask
}

pub fn in_autolink_at(scan: &Scan<'_>, position: usize) -> bool {
    if position >= scan.text.len() {
        return false;
    }
    let mask = scan.autolink_mask.get_or_init(|| {
        if contains_ascii_ci(scan.text, b"://") || contains_ascii_ci(scan.text, b"www.") {
            build_autolink_mask(scan)
        } else {
            Vec::new()
        }
    });
    mask.get(position) == Some(&1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn fences_and_spans_are_classified() {
        let text = wide("before\n```rust\ncode\n```\nafter `code`");
        let scan = Scan::new(&text);
        assert!(is_fence_at(&scan, 10));
        assert!(is_fence_at(&scan, 20));
        assert!(!is_fence_at(&scan, 26));
        let code = text.iter().rposition(|unit| *unit == b'`' as u16).unwrap();
        assert!(is_code_at(&scan, code));
        assert!(!is_code_at(&scan, 1));
    }

    #[test]
    fn open_span_and_fence_are_reported() {
        let text = wide("a `open");
        let scan = Scan::new(&text);
        assert_eq!(scan.open_span.unwrap().start, 2);

        let text = wide("```rust\nbody");
        let scan = Scan::new(&text);
        assert!(scan.open_fence.is_some());
    }

    #[test]
    fn math_and_link_masks() {
        let text = wide("a $x$ b [label](https://a_b) <x y>");
        let scan = Scan::new(&text);
        assert!(in_math_at(&scan, 4, true));
        let url = text
            .windows(4)
            .position(|window| window == [b'h' as u16, b't' as u16, b't' as u16, b'p' as u16])
            .unwrap();
        assert!(in_link_url_at(&scan, url));
        let tag = text.iter().position(|unit| *unit == b'<' as u16).unwrap();
        assert!(in_html_tag_at(&scan, tag + 1));
    }

    #[test]
    fn autolink_mask_includes_url() {
        let text = wide("See https://example.com/a_b and x");
        let scan = Scan::new(&text);
        assert!(in_autolink_at(&scan, 7));
        assert!(!in_autolink_at(&scan, 0));
    }

    #[test]
    fn code_unit_domain_test_keeps_an_emoji_in_a_url() {
        let text = wide("https://example.com/😀_x");
        let scan = Scan::new(&text);
        assert!(in_autolink_at(&scan, text.len() - 1));
    }
}
