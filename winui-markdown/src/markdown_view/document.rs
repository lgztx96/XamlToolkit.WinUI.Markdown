//! The renderer-neutral document tree of `MarkdownView`.
//!
//! The shared md4c callback stream is folded into a small tree of blocks and inlines. The
//! tree keeps the original text (and link targets) and contains no UI objects, so it can be
//! rebuilt for every streaming update and laid out by DirectWrite without touching XAML.

use std::cell::OnceCell;
use std::sync::Arc;
use windows_core::HSTRING;

use crate::markdown_parse::{
    self, AdmonitionKind, Block as MdBlock, BlockKind, Sink, Span, SpanKind, TextAlign, TextKind,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    pub blocks: Vec<Block>,
    pub anchors: std::collections::HashMap<String, usize>,
    /// Anchor key per block, for removing the discarded streaming tail.
    pub(crate) anchor_keys: Vec<Option<String>>,
}

impl Document {
    /// The UTF-16 text SelectAll copies, without building a text layout.
    pub(crate) fn rendered_wide(&self) -> Vec<u16> {
        let mut text = Vec::new();
        for block in &self.blocks {
            append_block_wide(block, &mut text);
        }
        text
    }

    #[cfg(test)]
    pub(crate) fn rendered_text(&self) -> String {
        String::from_utf16_lossy(&self.rendered_wide())
    }

    pub(crate) fn has_text(&self) -> bool {
        self.blocks.iter().any(block_has_text)
    }
}

fn block_has_text(block: &Block) -> bool {
    match block {
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
            inlines_have_text(content)
        }
        Block::Code { text, .. } => !text.is_empty(),
        Block::Quote { blocks, .. } => blocks.iter().any(block_has_text),
        Block::List { items, .. } => items
            .iter()
            .any(|item| item.blocks.iter().any(block_has_text)),
        Block::Table { rows, .. } => rows
            .iter()
            .any(|row| row.iter().any(|cell| inlines_have_text(cell))),
        Block::Rule | Block::Anchor { .. } => false,
    }
}

fn inlines_have_text(inlines: &[Inline]) -> bool {
    inlines.iter().any(|inline| match inline {
        Inline::Text(text) => !text.is_empty(),
        Inline::Code(text) => !text.is_empty(),
        Inline::SoftBreak | Inline::HardBreak => true,
        Inline::Strong(content)
        | Inline::Emphasis(content)
        | Inline::Strike(content)
        | Inline::Superscript(content)
        | Inline::Subscript(content)
        | Inline::Mark(content)
        | Inline::Link { content, .. } => inlines_have_text(content),
        Inline::Math { tex, .. } => !tex.is_empty(),
        Inline::Image { .. } => false,
    })
}

fn append_piece_prefix(text: &mut Vec<u16>, first: u16) {
    let newline = u16::from(b'\n');
    if !text.is_empty() && text.last() != Some(&newline) && first != newline {
        text.push(newline);
    }
}

fn first_inline_unit(inlines: &[Inline]) -> Option<u16> {
    for inline in inlines {
        let first = match inline {
            Inline::Text(value) => value.first_wide_unit(),
            Inline::Code(value) => value.encode_utf16().next(),
            Inline::SoftBreak => Some(u16::from(b' ')),
            Inline::HardBreak => Some(u16::from(b'\n')),
            Inline::Strong(content)
            | Inline::Emphasis(content)
            | Inline::Strike(content)
            | Inline::Superscript(content)
            | Inline::Subscript(content)
            | Inline::Mark(content)
            | Inline::Link { content, .. } => first_inline_unit(content),
            Inline::Math { tex, .. } => tex.encode_utf16().next(),
            Inline::Image { .. } => None,
        };
        if first.is_some() {
            return first;
        }
    }
    None
}

fn append_block_wide(block: &Block, text: &mut Vec<u16>) {
    match block {
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
            if let Some(first) = first_inline_unit(content) {
                append_piece_prefix(text, first);
                append_inline_wide(content, text);
            }
        }
        Block::Code { text: code, .. } => {
            if let Some(first) = code.encode_utf16().next() {
                append_piece_prefix(text, first);
                text.extend(code.encode_utf16());
            }
        }
        Block::Quote { blocks, .. } => {
            for block in blocks {
                append_block_wide(block, text);
            }
        }
        Block::List { items, .. } => {
            for item in items {
                for block in &item.blocks {
                    append_block_wide(block, text);
                }
            }
        }
        Block::Table { rows, .. } => {
            for row in rows {
                for cell in row {
                    if let Some(first) = first_inline_unit(cell) {
                        append_piece_prefix(text, first);
                        append_inline_wide(cell, text);
                    }
                }
            }
        }
        Block::Rule => {}
        Block::Anchor { .. } => {}
    }
}

fn append_inline_wide(inlines: &[Inline], text: &mut Vec<u16>) {
    for inline in inlines {
        match inline {
            Inline::Text(value) => value.append_wide(text),
            Inline::Code(value) => text.extend(value.encode_utf16()),
            Inline::SoftBreak => text.push(u16::from(b' ')),
            Inline::HardBreak => text.push(u16::from(b'\n')),
            Inline::Strong(content)
            | Inline::Emphasis(content)
            | Inline::Strike(content)
            | Inline::Superscript(content)
            | Inline::Subscript(content)
            | Inline::Mark(content)
            | Inline::Link { content, .. } => append_inline_wide(content, text),
            // Copying a rendered formula yields its TeX source. Images have no stable
            // text equivalent here, so they stay out.
            Inline::Math { tex, .. } => text.extend(tex.encode_utf16()),
            Inline::Image { .. } => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph {
        content: Vec<Inline>,
        align: Align,
        /// Folding md4c's tight-item text must not add paragraph margins.
        tight: bool,
    },
    Heading {
        level: u8,
        content: Vec<Inline>,
        align: Align,
    },
    Code {
        language: String,
        text: String,
    },
    Quote {
        kind: Option<AdmonitionKind>,
        blocks: Vec<Block>,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Table {
        alignments: Vec<Align>,
        header_rows: usize,
        rows: Vec<Vec<Vec<Inline>>>,
        widths: Vec<Option<f32>>,
        align: Align,
    },
    Rule,
    /// HTML anchor target; zero height.
    Anchor {
        id: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

/// Text stored by a document node, sharing an HSTRING range when possible.
#[derive(Debug, Default)]
pub struct Text {
    segments: Vec<TextStorage>,
    cache: OnceCell<String>,
}

#[derive(Clone, Debug)]
enum TextStorage {
    Owned(Arc<String>),
    OwnedWide(Arc<Vec<u16>>),
    Shared {
        source: HSTRING,
        start: u32,
        end: u32,
    },
}

impl Clone for Text {
    fn clone(&self) -> Self {
        Self {
            segments: self.segments.clone(),
            cache: OnceCell::new(),
        }
    }
}

impl Text {
    pub(crate) fn push_shared(&mut self, source: HSTRING, start: u32, end: u32) {
        if start >= end {
            return;
        }
        self.cache.take();
        self.segments
            .push(TextStorage::Shared { source, start, end });
    }

    pub(crate) fn push_wide(&mut self, value: &[u16]) {
        if value.is_empty() {
            return;
        }
        self.cache.take();
        if let Some(TextStorage::OwnedWide(last)) = self.segments.last_mut()
            && let Some(last) = Arc::get_mut(last)
        {
            last.extend_from_slice(value);
            return;
        }
        self.segments
            .push(TextStorage::OwnedWide(Arc::new(value.to_vec())));
    }

    pub(crate) fn push(&mut self, value: char) {
        self.cache.take();
        if let Some(TextStorage::Owned(last)) = self.segments.last_mut()
            && let Some(last) = Arc::get_mut(last)
        {
            last.push(value);
            return;
        }
        self.segments
            .push(TextStorage::Owned(Arc::new(value.to_string())));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.segments.iter().all(|segment| match segment {
            TextStorage::Owned(text) => text.is_empty(),
            TextStorage::OwnedWide(text) => text.is_empty(),
            TextStorage::Shared { start, end, .. } => start == end,
        })
    }

    pub(crate) fn is_blank(&self) -> bool {
        self.segments.iter().all(|segment| match segment {
            TextStorage::Owned(text) => text.trim().is_empty(),
            TextStorage::OwnedWide(text) => char::decode_utf16(text.iter().copied())
                .all(|unit| unit.is_ok_and(char::is_whitespace)),
            TextStorage::Shared { source, start, end } => {
                let units: &[u16] = source;
                units
                    .get(*start as usize..*end as usize)
                    .is_none_or(|text| {
                        char::decode_utf16(text.iter().copied())
                            .all(|unit| unit.is_ok_and(char::is_whitespace))
                    })
            }
        })
    }

    pub(crate) fn char_count(&self) -> usize {
        self.segments
            .iter()
            .map(|segment| match segment {
                TextStorage::Owned(text) => text.chars().count(),
                TextStorage::OwnedWide(text) => char::decode_utf16(text.iter().copied()).count(),
                TextStorage::Shared { source, start, end } => {
                    let units: &[u16] = source;
                    units
                        .get(*start as usize..*end as usize)
                        .map(|text| char::decode_utf16(text.iter().copied()).count())
                        .unwrap_or(0)
                }
            })
            .sum()
    }

    pub(crate) fn into_string(mut self) -> String {
        if self.segments.len() == 1 {
            let segment = self.segments.pop().expect("one segment");
            match segment {
                TextStorage::Owned(value) => {
                    return Arc::try_unwrap(value).unwrap_or_else(|value| (*value).clone());
                }
                TextStorage::OwnedWide(value) => {
                    return String::from_utf16_lossy(value.as_slice());
                }
                TextStorage::Shared { source, start, end } => {
                    let units: &[u16] = &source;
                    return units
                        .get(start as usize..end as usize)
                        .map(String::from_utf16_lossy)
                        .unwrap_or_default();
                }
            }
        }
        let mut value = String::new();
        for segment in self.segments {
            match segment {
                TextStorage::Owned(text) => value.push_str(&text),
                TextStorage::OwnedWide(text) => {
                    value.push_str(&String::from_utf16_lossy(text.as_slice()));
                }
                TextStorage::Shared { source, start, end } => {
                    let units: &[u16] = &source;
                    if let Some(shared) = units.get(start as usize..end as usize) {
                        value.push_str(&String::from_utf16_lossy(shared));
                    }
                }
            }
        }
        value
    }

    pub(crate) fn push_str(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        self.cache.take();
        if let Some(TextStorage::Owned(last)) = self.segments.last_mut()
            && let Some(last) = Arc::get_mut(last)
        {
            last.push_str(value);
            return;
        }
        self.segments
            .push(TextStorage::Owned(Arc::new(value.to_string())));
    }

    #[cfg(test)]
    pub(crate) fn has_shared_segments(&self) -> bool {
        self.segments
            .iter()
            .any(|segment| matches!(segment, TextStorage::Shared { .. }))
    }

    #[cfg(test)]
    pub(crate) fn has_wide_segments(&self) -> bool {
        self.segments
            .iter()
            .any(|segment| matches!(segment, TextStorage::OwnedWide(_)))
    }

    fn first_wide_unit(&self) -> Option<u16> {
        self.segments.iter().find_map(|segment| match segment {
            TextStorage::Owned(text) => text.encode_utf16().next(),
            TextStorage::OwnedWide(text) => text.first().copied(),
            TextStorage::Shared { source, start, end } => {
                let units: &[u16] = source;
                units.get(*start as usize..*end as usize)?.first().copied()
            }
        })
    }

    /// Appends the UTF-16 units without materializing the UTF-8 cache.
    pub(crate) fn append_wide(&self, out: &mut Vec<u16>) {
        for segment in &self.segments {
            match segment {
                TextStorage::Owned(text) => out.extend(text.encode_utf16()),
                TextStorage::OwnedWide(text) => out.extend_from_slice(text),
                TextStorage::Shared { source, start, end } => {
                    let units: &[u16] = source;
                    if let Some(shared) = units.get(*start as usize..*end as usize) {
                        out.extend_from_slice(shared);
                    }
                }
            }
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        if let Some(value) = self.cache.get() {
            return value;
        }
        if let [TextStorage::Owned(text)] = self.segments.as_slice() {
            return text.as_str();
        }
        let mut value = String::new();
        for segment in &self.segments {
            match segment {
                TextStorage::Owned(text) => value.push_str(text),
                TextStorage::OwnedWide(text) => value.push_str(&String::from_utf16_lossy(text)),
                TextStorage::Shared { source, start, end } => {
                    let units: &[u16] = source;
                    if let Some(shared) = units.get(*start as usize..*end as usize) {
                        value.push_str(&String::from_utf16_lossy(shared));
                    }
                }
            }
        }
        let _ = self.cache.set(value);
        self.cache
            .get()
            .expect("the text cache was just initialized")
    }
}

impl std::ops::Deref for Text {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl From<String> for Text {
    fn from(value: String) -> Self {
        Self {
            segments: vec![TextStorage::Owned(Arc::from(value))],
            cache: OnceCell::new(),
        }
    }
}

impl From<&str> for Text {
    fn from(value: &str) -> Self {
        Self::from(value.to_string())
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Text {}

impl PartialEq<str> for Text {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text(Text),
    SoftBreak,
    HardBreak,
    Strong(Vec<Inline>),
    Emphasis(Vec<Inline>),
    Strike(Vec<Inline>),
    Superscript(Vec<Inline>),
    Subscript(Vec<Inline>),
    /// `==highlight==` or `<mark>`; the view paints only a background.
    Mark(Vec<Inline>),
    Code(String),
    Math {
        tex: String,
        display: bool,
    },
    Link {
        url: String,
        content: Vec<Inline>,
    },
    Image {
        url: String,
        title: String,
        alt: String,
        width: Option<f32>,
        height: Option<f32>,
        /// HTML image alignment; left/right floats beside the next block.
        align: Option<Align>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// Parses `text` (after remend, when streaming) into the renderer's tree.
#[cfg(test)]
pub fn parse(text: &str) -> Document {
    parse_fragment(markdown_parse::strip_metadata(text))
}

/// Parses UTF-16 text that is not backed by an HSTRING.
pub(crate) fn parse_wide(text: &[u16]) -> Document {
    let stripped = crate::markdown_parse::strip_metadata_wide(text);
    parse_fragment_wide(stripped)
}

fn parse_fragment_wide(text: &[u16]) -> Document {
    let blocks = parse_fragment_blocks_wide(text);
    let (anchors, anchor_keys) = collect_anchors(&blocks);
    Document {
        blocks,
        anchors,
        anchor_keys,
    }
}

/// Parses an independent block fragment without stripping document metadata.
pub(crate) fn parse_hstring(text: &HSTRING) -> Document {
    let units: &[u16] = text;
    let stripped = crate::markdown_parse::strip_metadata_wide(units);
    let start = (stripped.as_ptr() as usize - units.as_ptr() as usize) / size_of::<u16>();
    parse_fragment_hstring(text, start, stripped.len())
}

fn parse_fragment_hstring(text: &HSTRING, start: usize, len: usize) -> Document {
    let mut builder = Builder::new();
    crate::markdown_parse::parse_hstring(text, start, len, &mut builder);
    let mut document = builder.finish();
    fold_leading_floats(&mut document.blocks);
    let (anchors, anchor_keys) = collect_anchors(&document.blocks);
    document.anchors = anchors;
    document.anchor_keys = anchor_keys;
    document
}

#[cfg(test)]
pub(crate) fn parse_fragment(text: &str) -> Document {
    let blocks = parse_fragment_blocks(text);
    let (anchors, anchor_keys) = collect_anchors(&blocks);
    Document {
        blocks,
        anchors,
        anchor_keys,
    }
}

#[cfg(test)]
fn parse_fragment_blocks(text: &str) -> Vec<Block> {
    let mut builder = Builder::new();
    markdown_parse::parse(text, &mut builder);
    let mut document = builder.finish();
    fold_leading_floats(&mut document.blocks);
    document.blocks
}

fn parse_fragment_blocks_wide(text: &[u16]) -> Vec<Block> {
    let mut builder = Builder::new();
    markdown_parse::parse_wide(text, &mut builder);
    let mut document = builder.finish();
    fold_leading_floats(&mut document.blocks);
    document.blocks
}

/// Reuses stable blocks and parses the new fragment plus the mutable tail.
#[cfg(test)]
pub(crate) fn parse_streaming(
    previous: Option<(&Document, usize)>,
    text: &str,
    previous_stable_len: usize,
    stable_len: usize,
) -> (Document, usize) {
    parse_streaming_with(
        previous,
        text.len(),
        previous_stable_len,
        stable_len,
        |from, to| parse_fragment_blocks(&text[from..to]),
    )
}

pub(crate) fn parse_streaming_wide(
    previous: Option<(&Document, usize)>,
    text: &[u16],
    previous_stable_len: usize,
    stable_len: usize,
) -> (Document, usize) {
    parse_streaming_with(
        previous,
        text.len(),
        previous_stable_len,
        stable_len,
        |from, to| parse_fragment_blocks_wide(&text[from..to]),
    )
}

fn parse_streaming_with(
    previous: Option<(&Document, usize)>,
    text_len: usize,
    previous_stable_len: usize,
    stable_len: usize,
    mut parse_fragment: impl FnMut(usize, usize) -> Vec<Block>,
) -> (Document, usize) {
    debug_assert!(previous_stable_len <= stable_len);
    debug_assert!(stable_len <= text_len);

    let mut blocks = Vec::new();
    let mut anchors = std::collections::HashMap::new();
    let mut anchor_keys = Vec::new();
    if let Some((previous, stable_blocks)) = previous {
        let retained_blocks = stable_blocks.min(previous.blocks.len());
        blocks.extend(previous.blocks.iter().take(retained_blocks).cloned());
        if previous.anchor_keys.len() == previous.blocks.len() {
            anchors.clone_from(&previous.anchors);
            anchor_keys.extend(previous.anchor_keys.iter().take(retained_blocks).cloned());
            remove_anchor_suffix(&mut anchors, &previous.anchor_keys, retained_blocks);
        } else {
            // Documents created before anchor bookkeeping cannot safely provide a
            // partial anchor map. Rebuild it once rather than risk stale destinations.
            anchors.clear();
            anchor_keys.clear();
        }
    }

    if previous_stable_len < stable_len {
        let newly_stable = parse_fragment(previous_stable_len, stable_len);
        blocks.extend(newly_stable);
    }
    let stable_blocks = blocks.len();
    let tail = parse_fragment(stable_len, text_len);
    blocks.extend(tail);

    if anchor_keys.len() == blocks.len() {
        let first = anchor_keys.len();
        append_anchors(&mut anchors, &mut anchor_keys, &blocks[first..]);
    } else {
        (anchors, anchor_keys) = collect_anchors(&blocks);
    }
    (
        Document {
            blocks,
            anchors,
            anchor_keys,
        },
        stable_blocks,
    )
}

/// Updates a cached document in place.
#[cfg(test)]
pub(crate) fn update_streaming(
    document: &mut Document,
    text: &str,
    previous_stable_len: usize,
    previous_stable_blocks: usize,
    stable_len: usize,
) -> (usize, usize) {
    update_streaming_with(
        document,
        text.len(),
        previous_stable_len,
        previous_stable_blocks,
        stable_len,
        |from, to| parse_fragment_blocks(&text[from..to]),
    )
}

pub(crate) fn update_streaming_wide(
    document: &mut Document,
    text: &[u16],
    previous_stable_len: usize,
    previous_stable_blocks: usize,
    stable_len: usize,
) -> (usize, usize) {
    update_streaming_with(
        document,
        text.len(),
        previous_stable_len,
        previous_stable_blocks,
        stable_len,
        |from, to| parse_fragment_blocks_wide(&text[from..to]),
    )
}

fn update_streaming_with(
    document: &mut Document,
    text_len: usize,
    previous_stable_len: usize,
    previous_stable_blocks: usize,
    stable_len: usize,
    mut parse_fragment: impl FnMut(usize, usize) -> Vec<Block>,
) -> (usize, usize) {
    debug_assert!(previous_stable_len <= stable_len);
    debug_assert!(stable_len <= text_len);

    let retained_blocks = previous_stable_blocks.min(document.blocks.len());
    let newly_stable = if previous_stable_len < stable_len {
        parse_fragment(previous_stable_len, stable_len)
    } else {
        Vec::new()
    };
    let tail = parse_fragment(stable_len, text_len);

    // The old mutable tail may still be identical (for example, when a newline merely
    // confirms the end of a paragraph). Preserve its measured slots only while block
    // equality proves that their rendered content did not change.
    let reusable_blocks = {
        let mut reusable = retained_blocks;
        for block in newly_stable.iter().chain(&tail) {
            if document
                .blocks
                .get(reusable)
                .is_some_and(|old| old == block)
            {
                reusable += 1;
            } else {
                break;
            }
        }
        reusable
    };

    if document.anchor_keys.len() == document.blocks.len() {
        remove_anchor_suffix(
            &mut document.anchors,
            &document.anchor_keys,
            retained_blocks,
        );
        document.anchor_keys.truncate(retained_blocks);
    } else {
        // This is a defensive fallback for a Document not produced by our parser.
        let (anchors, anchor_keys) = collect_anchors(&document.blocks[..retained_blocks]);
        document.anchors = anchors;
        document.anchor_keys = anchor_keys;
    }

    document.blocks.truncate(retained_blocks);
    document.blocks.extend(newly_stable);
    let stable_blocks = document.blocks.len();
    document.blocks.extend(tail);
    append_anchors(
        &mut document.anchors,
        &mut document.anchor_keys,
        &document.blocks[retained_blocks..],
    );
    (stable_blocks, reusable_blocks)
}

fn collect_anchors(
    blocks: &[Block],
) -> (
    std::collections::HashMap<String, usize>,
    Vec<Option<String>>,
) {
    let mut anchors = std::collections::HashMap::new();
    let mut anchor_keys = Vec::with_capacity(blocks.len());
    append_anchors(&mut anchors, &mut anchor_keys, blocks);
    (anchors, anchor_keys)
}

/// Adds anchor entries for a block range; the first duplicate id wins.
fn append_anchors(
    anchors: &mut std::collections::HashMap<String, usize>,
    anchor_keys: &mut Vec<Option<String>>,
    blocks: &[Block],
) {
    let first_index = anchor_keys.len();
    for (offset, block) in blocks.iter().enumerate() {
        let index = first_index + offset;
        let key = match block {
            Block::Anchor { id } if !id.is_empty() => {
                if anchors.contains_key(id) {
                    None
                } else {
                    anchors.insert(id.clone(), index);
                    Some(id.clone())
                }
            }
            Block::Heading { content, .. } => {
                let mut units = Vec::new();
                append_inline_wide(content, &mut units);
                let text = String::from_utf16_lossy(&units);
                let slug = slugify(&text);
                if slug.is_empty() {
                    None
                } else {
                    let mut id = slug.clone();
                    let mut suffix = 1;
                    while anchors.contains_key(&id) {
                        id = format!("{slug}-{suffix}");
                        suffix += 1;
                    }
                    anchors.insert(id.clone(), index);
                    Some(id)
                }
            }
            _ => None,
        };
        anchor_keys.push(key);
    }
}

/// Removes anchor entries created by the discarded suffix.
fn remove_anchor_suffix(
    anchors: &mut std::collections::HashMap<String, usize>,
    anchor_keys: &[Option<String>],
    retained_blocks: usize,
) {
    for (index, key) in anchor_keys.iter().enumerate().skip(retained_blocks) {
        if let Some(key) = key
            && anchors.get(key) == Some(&index)
        {
            anchors.remove(key);
        }
    }
}

fn slugify(text: &str) -> String {
    let mut slug = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_alphanumeric() {
            for lower in character.to_lowercase() {
                slug.push(lower);
            }
        } else if character == '-' || character == '_' {
            slug.push(character);
        } else if character.is_whitespace() {
            slug.push('-');
        }
    }
    slug
}

/// Moves an aligned HTML image to the following block so layout can float it.
fn fold_leading_floats(blocks: &mut Vec<Block>) {
    let mut source = std::mem::take(blocks).into_iter().peekable();
    let mut result = Vec::new();
    while let Some(block) = source.next() {
        if let Some(float) = leading_float_inline(&block)
            && source
                .peek()
                .is_some_and(|next| matches!(next, Block::Heading { .. } | Block::Paragraph { .. }))
        {
            let mut host = source.next().expect("peeked");
            match &mut host {
                Block::Heading { content, .. } | Block::Paragraph { content, .. } => {
                    content.insert(0, float);
                }
                _ => unreachable!("peeked a heading or paragraph"),
            }
            result.push(host);
            continue;
        }
        result.push(block);
    }
    for block in &mut result {
        match block {
            Block::Quote { blocks, .. } => fold_leading_floats(blocks),
            Block::List { items, .. } => {
                for item in items {
                    fold_leading_floats(&mut item.blocks);
                }
            }
            _ => {}
        }
    }
    *blocks = result;
}

fn leading_float_inline(block: &Block) -> Option<Inline> {
    let Block::Paragraph { content, .. } = block else {
        return None;
    };
    let mut float = None;
    for inline in content {
        match inline {
            Inline::Text(text) if text.is_blank() => continue,
            Inline::Image {
                align: Some(Align::Left | Align::Right),
                ..
            } if float.is_none() => float = Some(inline.clone()),
            Inline::Link { content, .. } if float.is_none() => {
                let mut inner_float = None;
                for child in content {
                    match child {
                        Inline::Image {
                            align: Some(Align::Left | Align::Right),
                            ..
                        } if inner_float.is_none() => inner_float = Some(child),
                        Inline::Text(text) if text.is_blank() => {}
                        _ => return None,
                    }
                }
                inner_float?;
                float = Some(inline.clone());
            }
            _ => return None,
        }
    }
    float
}

struct Frame {
    kind: FrameKind,
    text: Text,
}

enum FrameKind {
    Doc(Vec<Block>),
    Quote {
        kind: Option<AdmonitionKind>,
        blocks: Vec<Block>,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Item {
        task: Option<bool>,
        blocks: Vec<Block>,
        inlines: Vec<Inline>,
    },
    Paragraph(Vec<Inline>),
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    Code {
        language: String,
        text: String,
    },
    Table(TableState),
    Inline {
        kind: InlineKind,
        content: Vec<Inline>,
    },
    Image {
        url: String,
        title: String,
        alt: String,
    },
    /// Raw HTML, plus blank/footnote sections the view does not render.
    Html(Text),
    Discard,
}

enum InlineKind {
    Strong,
    Emphasis,
    Strike,
    Superscript,
    Subscript,
    Mark,
    Code,
    Math { display: bool },
    Link(String),
    Plain,
    Transparent,
}

struct TableState {
    alignments: Vec<Align>,
    widths: Vec<Option<f32>>,
    rows: Vec<Vec<Vec<Inline>>>,
    header_rows: usize,
    row: Vec<Vec<Inline>>,
    cell: Vec<Inline>,
    in_cell: bool,
    row_has_header: bool,
}

impl TableState {
    fn finish_cell(&mut self) {
        if self.in_cell {
            self.row.push(std::mem::take(&mut self.cell));
            self.in_cell = false;
        }
    }

    fn finish_row(&mut self) {
        self.finish_cell();
        if !self.row.is_empty() {
            if self.row_has_header {
                self.header_rows += 1;
            }
            self.rows.push(std::mem::take(&mut self.row));
        }
        self.row_has_header = false;
    }
}

impl Frame {
    fn push_soft_break(&mut self) {
        let inlines = match &mut self.kind {
            FrameKind::Paragraph(inlines)
            | FrameKind::Heading {
                content: inlines, ..
            }
            | FrameKind::Inline {
                content: inlines, ..
            } => inlines,
            FrameKind::Table(table) => &mut table.cell,
            FrameKind::Item { inlines, .. } => inlines,
            _ => return,
        };
        if !matches!(inlines.last(), Some(Inline::HardBreak)) {
            inlines.push(Inline::SoftBreak);
        }
    }

    fn push_inline(&mut self, inline: Inline) {
        match &mut self.kind {
            FrameKind::Paragraph(inlines)
            | FrameKind::Heading {
                content: inlines, ..
            }
            | FrameKind::Inline {
                content: inlines, ..
            } => inlines.push(inline),
            FrameKind::Table(table) => table.cell.push(inline),
            FrameKind::Item { inlines, .. } => inlines.push(inline),
            FrameKind::Image { alt, .. } => {
                if let Inline::Text(text) = inline {
                    alt.push_str(&text);
                }
            }
            _ => {}
        }
    }
}

struct Builder {
    frames: Vec<Frame>,
    html_tags: Vec<(String, usize)>,
    html_blocks: Vec<(String, Align)>,
    html_align: Align,
    pending_anchors: Vec<String>,
}

impl Builder {
    fn new() -> Self {
        Self {
            frames: vec![Frame {
                kind: FrameKind::Doc(Vec::new()),
                text: Text::default(),
            }],
            html_tags: Vec::new(),
            html_blocks: Vec::new(),
            html_align: Align::Left,
            pending_anchors: Vec::new(),
        }
    }

    fn finish(mut self) -> Document {
        self.flush_text();
        while self.frames.len() > 1 {
            self.close_frame();
        }
        let FrameKind::Doc(blocks) = self
            .frames
            .pop()
            .map(|frame| frame.kind)
            .unwrap_or(FrameKind::Doc(Vec::new()))
        else {
            unreachable!("the root frame is the document")
        };
        Document {
            blocks,
            anchors: std::collections::HashMap::new(),
            anchor_keys: Vec::new(),
        }
    }

    fn top(&self) -> &Frame {
        self.frames
            .last()
            .expect("the document frame is always open")
    }

    fn flush_text(&mut self) {
        let Some(frame) = self.frames.last_mut() else {
            return;
        };
        let text = std::mem::take(&mut frame.text);
        if text.is_empty() {
            return;
        }
        match &mut frame.kind {
            FrameKind::Code { text: code, .. } => code.push_str(text.as_str()),
            FrameKind::Image { alt, .. } => alt.push_str(text.as_str()),
            FrameKind::Html(_) | FrameKind::Discard => {}
            // Code/math span text is consumed by the span's own leave handler.
            FrameKind::Inline {
                kind: InlineKind::Code | InlineKind::Math { .. },
                ..
            } => frame.text = text,
            FrameKind::Paragraph(inlines)
            | FrameKind::Heading {
                content: inlines, ..
            }
            | FrameKind::Inline {
                content: inlines, ..
            } => inlines.push(Inline::Text(text)),
            FrameKind::Table(table) => table.cell.push(Inline::Text(text)),
            FrameKind::Item { inlines, .. } => inlines.push(Inline::Text(text)),
            FrameKind::Doc(_) | FrameKind::Quote { .. } | FrameKind::List { .. } => {}
        }
    }

    fn append_inline(&mut self, inline: Inline) {
        self.flush_text();
        if let Some(frame) = self.frames.last_mut() {
            frame.push_inline(inline);
        }
    }

    fn inline_html(&mut self, raw: &str) {
        for token in super::html::tokens(raw) {
            match token {
                super::html::Token::Text(text) => {
                    self.append_inline(Inline::Text(text.into()));
                }
                super::html::Token::Open {
                    name,
                    attrs,
                    self_closing,
                } => self.open_html_tag(&name, &attrs, self_closing),
                super::html::Token::Close(name) => self.close_html_tag(&name),
            }
        }
    }

    fn open_html_tag(&mut self, name: &str, attrs: &[(String, String)], self_closing: bool) {
        for (key, value) in attrs {
            if key == "id" && !value.is_empty() {
                self.pending_anchors.push(value.clone());
            }
        }
        if name == "a"
            && let Some((_, value)) = attrs.iter().find(|(key, _)| key == "name")
            && !value.is_empty()
        {
            self.pending_anchors.push(value.clone());
        }
        let value = |key: &str| {
            attrs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        if self_closing || matches!(name, "br" | "hr" | "img" | "wbr") {
            match name {
                "br" | "wbr" => self.append_inline(Inline::HardBreak),
                "hr" => self.append_inline(Inline::HardBreak),
                "img" => {
                    if let Some(url) = value("src") {
                        self.append_inline(Inline::Image {
                            url: url.to_string(),
                            title: value("title").unwrap_or_default().to_string(),
                            alt: value("alt").unwrap_or_default().to_string(),
                            width: super::html::attr_dimension(attrs, "width"),
                            height: super::html::attr_dimension(attrs, "height"),
                            align: super::html::attrs_align(attrs),
                        });
                    }
                }
                _ => {}
            }
            return;
        }
        let kind = match name {
            "b" | "strong" => InlineKind::Strong,
            "i" | "em" => InlineKind::Emphasis,
            "s" | "del" | "strike" => InlineKind::Strike,
            "sup" => InlineKind::Superscript,
            "sub" => InlineKind::Subscript,
            "mark" => InlineKind::Mark,
            "code" => InlineKind::Code,
            "a" => value("href")
                .map(|url| InlineKind::Link(url.to_string()))
                .unwrap_or(InlineKind::Transparent),
            _ => InlineKind::Transparent,
        };
        let depth = self.frames.len();
        self.push_frame(FrameKind::Inline {
            kind,
            content: Vec::new(),
        });
        self.html_tags.push((name.to_string(), depth));
    }

    fn close_html_tag(&mut self, name: &str) {
        let Some(position) = self.html_tags.iter().rposition(|(tag, _)| tag == name) else {
            return;
        };
        let (_, depth) = self.html_tags.remove(position);
        while self.frames.len() > depth + 1 {
            self.close_frame();
        }
        if self.frames.len() == depth + 1 {
            self.close_frame();
        }
    }

    fn append_block(&mut self, block: Block) {
        self.flush_text();
        let anchors = std::mem::take(&mut self.pending_anchors);
        if let Some(frame) = self.frames.last_mut() {
            match &mut frame.kind {
                FrameKind::Doc(blocks) | FrameKind::Quote { blocks, .. } => {
                    blocks.extend(anchors.into_iter().map(|id| Block::Anchor { id }));
                    blocks.push(block);
                }
                FrameKind::Item {
                    blocks: item_blocks,
                    inlines,
                    ..
                } => {
                    if !inlines.is_empty() {
                        item_blocks.push(Block::Paragraph {
                            content: std::mem::take(inlines),
                            align: self.html_align,
                            tight: true,
                        });
                    }
                    item_blocks.extend(anchors.into_iter().map(|id| Block::Anchor { id }));
                    item_blocks.push(block);
                }
                _ => {}
            }
        }
    }

    /// Closes raw-HTML inline frames without consuming Markdown spans.
    fn close_raw_html_frames(&mut self) {
        while let Some(Frame {
            kind: FrameKind::Inline { .. },
            ..
        }) = self.frames.last()
        {
            let depth = self.frames.len() - 1;
            if !self
                .html_tags
                .iter()
                .any(|(_, tag_depth)| *tag_depth == depth)
            {
                break;
            }
            self.close_frame();
        }
    }

    fn close_frame(&mut self) {
        self.flush_text();
        let Some(frame) = self.frames.pop() else {
            return;
        };
        let depth = self.frames.len();
        self.html_tags.retain(|(_, tag_depth)| *tag_depth < depth);
        match frame.kind {
            FrameKind::Inline { kind, content } => {
                let inline = match kind {
                    InlineKind::Strong => Inline::Strong(content),
                    InlineKind::Emphasis => Inline::Emphasis(content),
                    InlineKind::Strike => Inline::Strike(content),
                    InlineKind::Superscript => Inline::Superscript(content),
                    InlineKind::Subscript => Inline::Subscript(content),
                    InlineKind::Mark => Inline::Mark(content),
                    InlineKind::Plain => Inline::Text(plain_text(&content).into()),
                    InlineKind::Code => Inline::Code(frame.text.into_string()),
                    InlineKind::Math { display } => Inline::Math {
                        tex: frame.text.into_string().trim().to_string(),
                        display,
                    },
                    InlineKind::Link(url) => Inline::Link { url, content },
                    InlineKind::Transparent => {
                        if let Some(parent) = self.frames.last_mut() {
                            for inline in content {
                                parent.push_inline(inline);
                            }
                        }
                        return;
                    }
                };
                if let Some(parent) = self.frames.last_mut() {
                    parent.push_inline(inline);
                }
            }
            FrameKind::Image { url, title, alt } => {
                if let Some(parent) = self.frames.last_mut() {
                    parent.push_inline(Inline::Image {
                        url,
                        title,
                        alt: if alt.is_empty() { String::new() } else { alt },
                        width: None,
                        height: None,
                        align: None,
                    });
                }
            }
            FrameKind::Paragraph(content) => {
                let block = inline_block(content, |content| Block::Paragraph {
                    content,
                    align: self.html_align,
                    tight: false,
                });
                if let Some(block) = block {
                    self.append_block(block);
                }
            }
            FrameKind::Heading { level, content } => {
                let block = inline_block(content, |content| Block::Heading {
                    level,
                    content,
                    align: self.html_align,
                });
                if let Some(block) = block {
                    self.append_block(block);
                }
            }
            FrameKind::Code { language, text } => {
                let mut text = text;
                while text.ends_with('\n') {
                    text.pop();
                }
                self.append_block(Block::Code { language, text });
            }
            FrameKind::Quote { kind, blocks } => self.append_block(Block::Quote { kind, blocks }),
            FrameKind::List {
                ordered,
                start,
                items,
            } => self.append_block(Block::List {
                ordered,
                start,
                items,
            }),
            FrameKind::Item {
                task,
                blocks,
                inlines,
            } => {
                let mut blocks = blocks;
                if !inlines.is_empty() {
                    blocks.push(Block::Paragraph {
                        content: inlines,
                        align: self.html_align,
                        tight: true,
                    });
                }
                if let Some(parent) = self.frames.last_mut()
                    && let FrameKind::List { items, .. } = &mut parent.kind
                {
                    items.push(ListItem { task, blocks });
                }
            }
            FrameKind::Table(mut table) => {
                table.finish_row();
                let block = Block::Table {
                    alignments: table.alignments,
                    header_rows: table.header_rows,
                    rows: table.rows,
                    widths: table.widths,
                    align: self.html_align,
                };
                self.append_block(block);
            }
            FrameKind::Html(raw) => {
                let raw = raw.into_string();
                let inherited = self.html_align;
                for block in super::html::parse_blocks_aligned(&raw, inherited) {
                    self.append_block(block);
                }
                self.update_html_blocks(&raw);
            }
            FrameKind::Doc(_) | FrameKind::Discard => {}
        }
    }

    /// Keeps block-level HTML alignment open across blank lines.
    fn update_html_blocks(&mut self, raw: &str) {
        for token in super::html::tokens(raw) {
            match token {
                super::html::Token::Open {
                    name,
                    attrs,
                    self_closing,
                } if !self_closing && is_align_container(&name) => {
                    let align = super::html::attrs_align(&attrs)
                        .or_else(|| (name == "center").then_some(Align::Center))
                        .unwrap_or(self.html_align);
                    self.html_blocks.push((name, align));
                    self.html_align = align;
                }
                super::html::Token::Close(name) => {
                    if let Some(position) =
                        self.html_blocks.iter().rposition(|(tag, _)| *tag == name)
                    {
                        self.html_blocks.truncate(position);
                        self.html_align = self
                            .html_blocks
                            .last()
                            .map(|(_, align)| *align)
                            .unwrap_or(Align::Left);
                    }
                }
                _ => {}
            }
        }
    }

    fn push_frame(&mut self, kind: FrameKind) {
        self.flush_text();
        self.frames.push(Frame {
            kind,
            text: Text::default(),
        });
    }

    fn cell_align(align: Option<TextAlign>) -> Align {
        match align {
            Some(TextAlign::Center) => Align::Center,
            Some(TextAlign::Right) => Align::Right,
            _ => Align::Left,
        }
    }

    fn top_is_table(&self) -> bool {
        matches!(self.top().kind, FrameKind::Table(_))
    }
}

fn is_align_container(name: &str) -> bool {
    matches!(
        name,
        "div"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "body"
            | "p"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
    )
}

fn plain_text(inlines: &[Inline]) -> String {
    let mut text = String::new();
    for inline in inlines {
        match inline {
            Inline::Text(value) => text.push_str(value.as_str()),
            Inline::Code(value) => text.push_str(value),
            Inline::Math { tex, .. } => text.push_str(tex),
            Inline::SoftBreak | Inline::HardBreak => text.push(' '),
            Inline::Strong(content)
            | Inline::Emphasis(content)
            | Inline::Strike(content)
            | Inline::Superscript(content)
            | Inline::Subscript(content)
            | Inline::Mark(content)
            | Inline::Link { content, .. } => text.push_str(&plain_text(content)),
            Inline::Image { alt, .. } => text.push_str(alt),
        }
    }
    text
}

fn inline_block(content: Vec<Inline>, make: impl FnOnce(Vec<Inline>) -> Block) -> Option<Block> {
    if content.is_empty() {
        None
    } else {
        Some(make(content))
    }
}

impl Sink for Builder {
    fn enter_block(&mut self, block: MdBlock) {
        self.flush_text();
        match block {
            MdBlock::Doc | MdBlock::Blank => {}
            MdBlock::Html => self.push_frame(FrameKind::Html(Text::default())),
            MdBlock::Quote => self.push_frame(FrameKind::Quote {
                kind: None,
                blocks: Vec::new(),
            }),
            MdBlock::Admonition { kind } => self.push_frame(FrameKind::Quote {
                kind: Some(kind),
                blocks: Vec::new(),
            }),
            MdBlock::Ul => {
                self.push_frame(FrameKind::List {
                    ordered: false,
                    start: 1,
                    items: Vec::new(),
                });
            }
            MdBlock::Ol { start } => {
                self.push_frame(FrameKind::List {
                    ordered: true,
                    start: start as u64,
                    items: Vec::new(),
                });
            }
            MdBlock::Li { task } => {
                self.push_frame(FrameKind::Item {
                    task,
                    blocks: Vec::new(),
                    inlines: Vec::new(),
                });
            }
            MdBlock::Hr => self.append_block(Block::Rule),
            MdBlock::Heading { level } => {
                self.push_frame(FrameKind::Heading {
                    level: level.clamp(1, 6) as u8,
                    content: Vec::new(),
                });
            }
            MdBlock::Code { language } => {
                self.push_frame(FrameKind::Code {
                    language,
                    text: String::new(),
                });
            }
            MdBlock::Paragraph => {
                // A table cell is already an inline container; md4c's paragraph wrapper
                // would only add an extra empty block.
                if !self.top_is_table() {
                    self.push_frame(FrameKind::Paragraph(Vec::new()));
                }
            }
            MdBlock::Table { columns, .. } => {
                self.push_frame(FrameKind::Table(TableState {
                    alignments: Vec::with_capacity(columns.max(0) as usize),
                    widths: Vec::new(),
                    rows: Vec::new(),
                    header_rows: 0,
                    row: Vec::new(),
                    cell: Vec::new(),
                    in_cell: false,
                    row_has_header: false,
                }));
            }
            MdBlock::Thead | MdBlock::Tbody => {}
            MdBlock::Tr => {
                if let Some(Frame {
                    kind: FrameKind::Table(table),
                    ..
                }) = self.frames.last_mut()
                {
                    table.finish_row();
                }
            }
            MdBlock::Th { align } | MdBlock::Td { align } => {
                if let Some(Frame {
                    kind: FrameKind::Table(table),
                    ..
                }) = self.frames.last_mut()
                {
                    table.finish_cell();
                    let index = table.row.len();
                    let alignment = Self::cell_align(align);
                    if table.alignments.len() <= index {
                        table.alignments.push(alignment);
                    }
                    table.in_cell = true;
                    if matches!(block, MdBlock::Th { .. }) {
                        table.row_has_header = true;
                    }
                }
            }
            MdBlock::FootnoteDefs | MdBlock::FootnoteDef { .. } => {
                self.push_frame(FrameKind::Discard);
            }
        }
    }

    fn leave_block(&mut self, kind: BlockKind) {
        self.flush_text();
        self.close_raw_html_frames();
        match kind {
            BlockKind::Th | BlockKind::Td => {
                if let Some(Frame {
                    kind: FrameKind::Table(table),
                    ..
                }) = self.frames.last_mut()
                {
                    table.finish_cell();
                }
            }
            BlockKind::Tr => {
                if let Some(Frame {
                    kind: FrameKind::Table(table),
                    ..
                }) = self.frames.last_mut()
                {
                    table.finish_row();
                }
            }
            BlockKind::Doc
            | BlockKind::Thead
            | BlockKind::Tbody
            | BlockKind::Hr
            | BlockKind::Blank => {}
            BlockKind::Html | BlockKind::FootnoteDefs => self.close_frame(),
            _ => self.close_frame(),
        }
    }

    fn enter_span(&mut self, span: Span) {
        self.flush_text();
        match span {
            Span::Image { src, title } => {
                self.push_frame(FrameKind::Image {
                    url: src,
                    title,
                    alt: String::new(),
                });
            }
            Span::Em => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Emphasis,
                content: Vec::new(),
            }),
            Span::Strong => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Strong,
                content: Vec::new(),
            }),
            Span::Del => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Strike,
                content: Vec::new(),
            }),
            Span::Link { href, .. } => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Link(href),
                content: Vec::new(),
            }),
            Span::Wikilink { target } => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Link(target),
                content: Vec::new(),
            }),
            Span::Code => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Code,
                content: Vec::new(),
            }),
            Span::Math => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Math { display: false },
                content: Vec::new(),
            }),
            Span::MathDisplay => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Math { display: true },
                content: Vec::new(),
            }),
            Span::Superscript => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Superscript,
                content: Vec::new(),
            }),
            Span::Subscript => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Subscript,
                content: Vec::new(),
            }),
            Span::Mark => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Mark,
                content: Vec::new(),
            }),
            Span::Plain => self.push_frame(FrameKind::Inline {
                kind: InlineKind::Plain,
                content: Vec::new(),
            }),
            Span::FootnoteRef { id } => {
                // Footnotes are unsupported by the Direct2D view: keep the source marker
                // as literal text instead of rendering a footnote, and drop the
                // definition section. Parsing must stay enabled so md4c does not
                // reinterpret `[^1]: note` as an ordinary link reference definition.
                self.push_frame(FrameKind::Inline {
                    kind: InlineKind::Plain,
                    content: vec![Inline::Text(format!("[^{id}]").into())],
                });
            }
        }
    }

    fn leave_span(&mut self, kind: SpanKind) {
        self.close_raw_html_frames();
        match kind {
            SpanKind::Image | SpanKind::FootnoteRef => self.close_frame(),
            _ => self.close_frame(),
        }
    }

    fn text_wide(&mut self, kind: TextKind, source: &HSTRING, start: u32, end: u32) {
        let units: &[u16] = source;
        let Some(slice) = units.get(start as usize..end as usize) else {
            return;
        };
        if matches!(kind, TextKind::Text | TextKind::Code | TextKind::Math) {
            if let Some(frame) = self.frames.last_mut() {
                frame.text.push_shared(source.clone(), start, end);
            }
        } else if kind == TextKind::Html {
            if let Some(Frame {
                kind: FrameKind::Html(raw),
                ..
            }) = self.frames.last_mut()
            {
                raw.push_shared(source.clone(), start, end);
            } else {
                let html = String::from_utf16_lossy(slice);
                self.inline_html(&html);
            }
        }
    }

    fn text_units(&mut self, kind: TextKind, units: &[u16]) {
        if matches!(kind, TextKind::Text | TextKind::Code | TextKind::Math)
            && let Some(frame) = self.frames.last_mut()
        {
            frame.text.push_wide(units);
        } else {
            let text = String::from_utf16_lossy(units);
            self.text(kind, &text);
        }
    }

    fn text(&mut self, kind: TextKind, text: &str) {
        match kind {
            TextKind::Text | TextKind::Code | TextKind::Math => {
                if let Some(frame) = self.frames.last_mut() {
                    frame.text.push_str(text);
                }
            }
            TextKind::Br => {
                if matches!(self.top().kind, FrameKind::Image { .. }) {
                    if let Some(frame) = self.frames.last_mut() {
                        frame.text.push(' ');
                    }
                } else {
                    self.append_inline(Inline::HardBreak);
                }
            }
            TextKind::SoftBr => {
                if matches!(self.top().kind, FrameKind::Image { .. }) {
                    if let Some(frame) = self.frames.last_mut() {
                        frame.text.push(' ');
                    }
                } else {
                    self.flush_text();
                    if let Some(frame) = self.frames.last_mut() {
                        frame.push_soft_break();
                    }
                }
            }
            TextKind::Html => {
                if let Some(Frame {
                    kind: FrameKind::Html(raw),
                    ..
                }) = self.frames.last_mut()
                {
                    raw.push_str(text);
                } else {
                    self.inline_html(text);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_text_matches_the_rendered_text() {
        for source in [
            "",
            "\n\n",
            "![alt](a.png)",
            "<img src=\"a.png\">",
            "<a id=\"target\"></a>",
            "---",
            "$x$",
            "plain",
            "`code`",
            "**bold**",
            "- first\n- second",
            "> quote",
            "| a |\n| - |\n| 1 |",
            "```rust\nfn main() {}\n```",
        ] {
            let document = parse(source);
            assert_eq!(
                document.has_text(),
                !document.rendered_text().is_empty(),
                "{source:?}"
            );
        }
    }

    #[test]
    fn a_centering_div_centers_the_table_but_not_the_following_list() {
        let document = parse(
            "<center>

<div align=\"center\">

|a|b|
|-|-|
|1|2|

</div>

- item
",
        );
        assert!(
            matches!(
                document.blocks.first(),
                Some(Block::Table {
                    align: Align::Center,
                    ..
                })
            ),
            "{:?}",
            document.blocks
        );
        let list = document
            .blocks
            .iter()
            .find_map(|block| match block {
                Block::List { items, .. } => Some(items),
                _ => None,
            })
            .expect("list");
        assert!(matches!(
            &list[0].blocks[0],
            Block::Paragraph {
                align: Align::Left,
                ..
            }
        ));
    }

    #[test]
    fn anchors_include_html_targets_and_heading_slugs() {
        let document = parse(
            "<a name=\"readme-top\"></a>\n\n# Hello World\n\n## Hello World\n\n<div id=\"footer\"></div>\n",
        );
        assert_eq!(document.anchors.get("readme-top"), Some(&0));
        assert_eq!(document.anchors.get("hello-world"), Some(&1));
        assert_eq!(document.anchors.get("hello-world-1"), Some(&2));
        assert_eq!(document.anchors.get("footer"), Some(&3));
    }

    #[test]
    fn builds_nested_inlines_and_links() {
        let document = parse("A **bold** and *italic* [link](https://example.com).\n");
        assert_eq!(document.blocks.len(), 1);
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected");
        };
        assert!(
            matches!(&content[1], Inline::Strong(items) if matches!(&items[0], Inline::Text(t) if t == "bold"))
        );
        assert!(
            matches!(&content[3], Inline::Emphasis(items) if matches!(&items[0], Inline::Text(t) if t == "italic"))
        );
        assert!(
            matches!(&content[5], Inline::Link { url, content } if url == "https://example.com" && matches!(&content[0], Inline::Text(t) if t == "link"))
        );
    }

    #[test]
    fn image_inside_a_link_has_no_text_sibling() {
        let document = parse("[![alt](https://example.com/pic.png)](https://example.com/target)\n");
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected: {:?}", document.blocks);
        };
        let Inline::Link { url, content } = &content[0] else {
            panic!("link expected: {content:?}");
        };
        assert_eq!(url, "https://example.com/target");
        assert_eq!(content.len(), 1, "{content:?}");
        assert!(
            matches!(&content[0], Inline::Image { url, alt, .. }
                if url == "https://example.com/pic.png" && alt == "alt"),
            "{content:?}"
        );
    }

    #[test]
    fn html_image_inside_a_link_has_no_text_sibling() {
        let document = parse(
            r#"<a href="https://example.com/target"><img src="https://example.com/pic.png" alt="alt"></a>
"#,
        );
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected: {:?}", document.blocks);
        };
        let Inline::Link { content, .. } = &content[0] else {
            panic!("link expected: {content:?}");
        };
        assert!(
            content
                .iter()
                .all(|inline| matches!(inline, Inline::Image { .. })),
            "{content:?}"
        );
    }

    #[test]
    fn admonitions_keep_their_kind() {
        let document = parse("> [!WARNING]\n> body\n");
        let Block::Quote { kind, blocks } = &document.blocks[0] else {
            panic!("quote expected: {:?}", document.blocks);
        };
        assert_eq!(*kind, Some(AdmonitionKind::Warning));
        assert!(!blocks.is_empty());
    }

    #[test]
    fn builds_lists_quotes_and_code() {
        let document = parse("- one\n- two\n\n> quote\n\n```rust\nfn main() {}\n```\n");
        assert!(
            matches!(&document.blocks[0], Block::List { ordered: false, items, .. } if items.len() == 2)
        );
        assert!(matches!(&document.blocks[1], Block::Quote { blocks, .. } if !blocks.is_empty()));
        assert!(
            matches!(&document.blocks[2], Block::Code { language, text } if language == "rust" && text.contains("fn main"))
        );
    }

    #[test]
    fn builds_tables_with_alignment_and_headers() {
        let document = parse("| a | b |\n|:--|--:|\n| 1 | 2 |\n");
        let Block::Table {
            alignments,
            header_rows,
            rows,
            ..
        } = &document.blocks[0]
        else {
            panic!("table expected");
        };
        assert_eq!(*header_rows, 1);
        assert_eq!(alignments, &[Align::Left, Align::Right]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].len(), 2);
    }

    #[test]
    fn renders_inline_html_basic_tags() {
        let document = parse(
            "Text <b>bold</b>, <a href=\"https://example.com\">link</a>, <img src=\"x.png\" alt=\"pic\"> and <span>tail</span>.
",
        );
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected: {:?}", document.blocks);
        };
        assert!(
            matches!(&content[1], Inline::Strong(items) if matches!(&items[0], Inline::Text(t) if t == "bold")),
            "{content:?}"
        );
        assert!(
            matches!(&content[3], Inline::Link { url, content } if url == "https://example.com" && matches!(&content[0], Inline::Text(t) if t == "link")),
            "{content:?}"
        );
        assert!(
            matches!(&content[5], Inline::Image { url, alt, .. } if url == "x.png" && alt == "pic"),
            "{content:?}"
        );
    }

    #[test]
    fn parses_markdown_and_html_superscripts_and_subscripts() {
        let document = parse("x^2^ H~2~O a<sup>3</sup> H<sub>4</sub>O\n");
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected: {:?}", document.blocks);
        };
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::Superscript(items)
                    if matches!(&items[0], Inline::Text(text) if text == "2"))),
            "{content:?}"
        );
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::Subscript(items)
                    if matches!(&items[0], Inline::Text(text) if text == "2"))),
            "{content:?}"
        );
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::Superscript(items)
                    if matches!(&items[0], Inline::Text(text) if text == "3"))),
            "{content:?}"
        );
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::Subscript(items)
                    if matches!(&items[0], Inline::Text(text) if text == "4"))),
            "{content:?}"
        );
    }

    #[test]
    fn footnote_syntax_stays_literal() {
        let document = parse(
            "Text[^1]

[^1]: note
",
        );
        assert_eq!(document.blocks.len(), 1, "{:?}", document.blocks);
        assert!(
            matches!(&document.blocks[0], Block::Paragraph { content, .. }
                if content.iter().any(|inline| matches!(inline, Inline::Text(text) if text.contains("[^1]")))),
            "{:?}",
            document.blocks
        );
        assert!(
            matches!(&document.blocks[0], Block::Paragraph { content, .. }
                if !content.iter().any(|inline| matches!(inline, Inline::Link { .. }))),
            "footnote syntax must not become a link: {:?}",
            document.blocks
        );
    }

    #[test]
    fn unclosed_inline_html_does_not_swallow_later_blocks() {
        let document = parse("Text <b>bold\n\nSecond paragraph\n");
        assert_eq!(document.blocks.len(), 2, "{:?}", document.blocks);
        assert!(
            matches!(&document.blocks[0], Block::Paragraph { content, .. }
                if matches!(&content[1], Inline::Strong(items)
                    if matches!(&items[0], Inline::Text(text) if text == "bold"))),
            "{:?}",
            document.blocks
        );
        assert!(
            matches!(&document.blocks[1], Block::Paragraph { content, .. }
                if matches!(&content[0], Inline::Text(text) if text == "Second paragraph")),
            "{:?}",
            document.blocks
        );
    }

    #[test]
    fn parses_markdown_and_html_highlights() {
        let document = parse("a ==marked== b <mark>html</mark>\n");
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected: {:?}", document.blocks);
        };
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::Mark(items)
                    if matches!(&items[0], Inline::Text(text) if text == "marked"))),
            "{content:?}"
        );
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::Mark(items)
                    if matches!(&items[0], Inline::Text(text) if text == "html"))),
            "{content:?}"
        );
    }

    #[test]
    fn raw_html_tables_are_parsed() {
        let document = parse(
            r#"<table align="center">
<thead><tr><th>类别</th><th>当前支持</th></tr></thead>
<tbody><tr><td>模型</td><td>OpenAI<br>Anthropic</td></tr></tbody>
</table>"#,
        );
        assert!(
            matches!(&document.blocks[0], Block::Table { header_rows: 1, rows, .. } if rows.len() == 2),
            "{:?}",
            document.blocks
        );
    }

    #[test]
    fn inline_html_links_wrap_images() {
        let document = parse(r#"<a href="https://example.com"><img src="x.png" width=125></a>"#);
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected: {:?}", document.blocks);
        };
        assert!(
            matches!(&content[0], Inline::Link { url, content }
                if url == "https://example.com"
                    && matches!(&content[0], Inline::Image { width: Some(125.0), .. })),
            "{content:?}"
        );
    }

    #[test]
    fn renders_the_common_centered_html_header() {
        let document = parse(
            r#"<p align="center">
<img src="docs/images/wct.png" alt="Windows Community Toolkit Gallery"/>
</p>

<h1 align="center">
    Windows Community Toolkit
</h1>

<h3 align="center">
  <a href="https://example.com/docs">Documentation</a>
  <span> · </span>
  <a href="https://example.com/labs">Labs</a>
</h3>
"#,
        );
        assert_eq!(document.blocks.len(), 3, "{:?}", document.blocks);
        assert!(matches!(
            &document.blocks[0],
            Block::Paragraph {
                align: Align::Center,
                content,
                ..
            } if matches!(&content[0], Inline::Image { url, .. } if url == "docs/images/wct.png")
        ));
        assert!(matches!(
            &document.blocks[1],
            Block::Heading {
                level: 1,
                align: Align::Center,
                content
            } if matches!(&content[0], Inline::Text(text) if text == "Windows Community Toolkit")
        ));
        assert!(
            matches!(&document.blocks[2], Block::Heading { level: 3, align: Align::Center, content }
            if matches!(&content[0], Inline::Link { url, .. } if url == "https://example.com/docs")
                && matches!(&content[1], Inline::Text(text) if text == " · ")
                && matches!(&content[2], Inline::Link { url, .. } if url == "https://example.com/labs"))
        );
    }

    #[test]
    fn details_keeps_text_and_picture_separate() {
        let document = parse(
            r#"<details>
You can easily install PowerToys from the Microsoft Store:
<p>
  <a href="https://aka.ms/getPowertoys"><picture><source srcset="badge-dark.png"><img src="badge-dark.png" width="148"></picture></a>
</p>
</details>
"#,
        );
        assert_eq!(document.blocks.len(), 2, "{:?}", document.blocks);
        assert!(
            matches!(&document.blocks[0], Block::Paragraph { content, .. }
            if matches!(&content[0], Inline::Text(text) if text.contains("PowerToys")))
        );
        assert!(
            matches!(&document.blocks[1], Block::Paragraph { content, .. }
            if matches!(&content[0], Inline::Link { content, .. }
                if matches!(&content[0], Inline::Image { url, .. } if url == "badge-dark.png")))
        );
    }

    #[test]
    fn centered_heading_spans_blank_lines() {
        let document = parse(
            r#"<h6 align="center">

<a href="https://example.com/a"><img src="a.svg" alt="A"></a> <a href="https://example.com/b"><img src="b.svg" alt="B"></a> <a href="https://example.com/c"><img src="c.svg" alt="C"></a>

</h6>
"#,
        );
        let Some(Block::Paragraph {
            align: Align::Center,
            content,
            ..
        }) = document.blocks.first()
        else {
            panic!("centered paragraph expected: {:?}", document.blocks);
        };
        let images = content
            .iter()
            .filter(|inline| {
                matches!(inline, Inline::Link { content, .. }
                if matches!(&content[0], Inline::Image { .. }))
            })
            .count();
        assert_eq!(images, 3, "{content:?}");
    }

    #[test]
    fn centered_html_div_spans_blank_lines() {
        let document = parse(
            r#"<div align="center">

[![AntDesign](https://example.com/a.svg)](https://example.com/a)
[![NuGet](https://example.com/b.svg)](https://example.com/b)

[更新日志](./CHANGELOG.zh-CN.md)

</div>

after
"#,
        );
        assert_eq!(document.blocks.len(), 3, "{:?}", document.blocks);
        assert!(matches!(
            &document.blocks[0],
            Block::Paragraph {
                align: Align::Center,
                ..
            }
        ));
        assert!(matches!(
            &document.blocks[1],
            Block::Paragraph {
                align: Align::Center,
                ..
            }
        ));
        assert!(matches!(
            &document.blocks[2],
            Block::Paragraph {
                align: Align::Left,
                ..
            }
        ));
    }

    #[test]
    fn banner_and_break_before_centered_div() {
        let document = parse(
            r#"<img src="./resources/images/readme/atomui-oss-banner.png"/>
<br/>
<div align="center">

[![AntDesign](https://example.com/a.svg)](https://example.com/a)

[更新日志](./CHANGELOG.zh-CN.md) · [提交Bug](https://example.com/issues)

</div>"#,
        );
        assert_eq!(document.blocks.len(), 3, "{:?}", document.blocks);
        assert!(matches!(
            &document.blocks[0],
            Block::Paragraph { content, align: Align::Left, .. }
                if matches!(&content[0], Inline::Image { url, .. }
                    if url == "./resources/images/readme/atomui-oss-banner.png")
        ));
        assert!(matches!(
            &document.blocks[1],
            Block::Paragraph {
                align: Align::Center,
                ..
            }
        ));
        assert!(matches!(
            &document.blocks[2],
            Block::Paragraph {
                align: Align::Center,
                ..
            }
        ));
    }

    #[test]
    fn cloned_text_buffers_copy_on_write() {
        let text = Text::from("one".to_string());
        let mut copy = text.clone();
        copy.push_str(" two");
        copy.push_wide(&" 😀".encode_utf16().collect::<Vec<_>>());
        assert_eq!(text.as_str(), "one");
        assert_eq!(copy.as_str(), "one two 😀");
    }

    #[test]
    fn a_hard_break_absorbs_the_following_soft_break() {
        let document = parse(
            "- item<br>
  `Web`
",
        );
        let Block::List { items, .. } = &document.blocks[0] else {
            panic!("list expected");
        };
        let Block::Paragraph { content, .. } = &items[0].blocks[0] else {
            panic!("paragraph expected");
        };
        assert!(matches!(content[1], Inline::HardBreak));
        assert!(
            !content
                .iter()
                .any(|inline| matches!(inline, Inline::SoftBreak))
        );
        assert!(matches!(&content[2], Inline::Code(text) if text == "Web"));
    }

    #[test]
    fn incomplete_markdown_is_handled_by_remend_not_the_parser() {
        // The tree itself is only ever fed remend's completed text by the control; this
        // test pins the shared parser's behavior for an unclosed emphasis marker.
        let document = parse("**open\n");
        assert!(matches!(&document.blocks[0], Block::Paragraph { .. }));
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;

    #[test]
    fn list_item_paragraphs_keep_their_text() {
        let document = parse("- first item\n- second item\n");
        let Block::List { items, .. } = &document.blocks[0] else {
            panic!("list expected: {:?}", document.blocks);
        };
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].blocks.len(),
            1,
            "item blocks: {:?}",
            items[0].blocks
        );
        let Block::Paragraph { content, .. } = &items[0].blocks[0] else {
            panic!("paragraph expected: {:?}", items[0].blocks);
        };
        assert_eq!(plain_text(content), "first item");
    }
}

#[cfg(test)]
mod streaming_tests {
    use super::{
        Block, Document, HSTRING, Inline, parse, parse_streaming, parse_streaming_wide, parse_wide,
    };
    use crate::markdown_view::streaming::{complete, stable_prefix_len, stable_prefix_len_wide};

    fn assert_streaming_prefixes_match(source: &str) {
        let mut previous: Option<(Document, usize)> = None;
        let mut previous_stable = 0;
        for end in 0..=source.len() {
            if !source.is_char_boundary(end) {
                continue;
            }
            let completed = complete(&source[..end]);
            let stable_len = stable_prefix_len(&completed);
            let (document, stable_blocks) = match &previous {
                Some((previous, stable_blocks)) if stable_len >= previous_stable => {
                    parse_streaming(
                        Some((previous, *stable_blocks)),
                        &completed,
                        previous_stable,
                        stable_len,
                    )
                }
                _ => parse_streaming(None, &completed, 0, stable_len),
            };
            assert_eq!(
                document,
                parse(&completed),
                "streaming prefix {:?}",
                &source[..end]
            );
            previous = Some((document, stable_blocks));
            previous_stable = stable_len;
        }
    }

    fn assert_in_place_prefixes_match(source: &str) {
        let mut document = Document::default();
        let mut stable_len = 0;
        let mut stable_blocks = 0;
        for end in 0..=source.len() {
            if !source.is_char_boundary(end) {
                continue;
            }
            let completed = complete(&source[..end]);
            let next_stable = stable_prefix_len(&completed);
            if next_stable < stable_len {
                document = Document::default();
                stable_len = 0;
                stable_blocks = 0;
            }
            let (next_blocks, _) = super::update_streaming(
                &mut document,
                &completed,
                stable_len,
                stable_blocks,
                next_stable,
            );
            assert_eq!(
                document,
                parse(&completed),
                "in-place prefix {:?}",
                &source[..end]
            );
            stable_len = next_stable;
            stable_blocks = next_blocks;
        }
    }

    #[test]
    fn every_streaming_prefix_matches_a_full_parse() {
        for source in [
            "Intro paragraph.\n\n- one\n- two\n\n  continued\n\n- three\n\nAfter the list.\n",
            "> quote\n> lines\n\n> second paragraph\n\nAfter.\n",
            "| a | b |\n| - | - |\n| 1 | 2 |\n\nAfter table.\n",
            "```rust\nfn main() {\n\n    println!();\n}\n```\n\nAfter fence.\n",
            "    indented code\n\n    more code\n\nAfter.\n",
            "1. first\n2. second\n\n10. tenth\n\nAfter.\n",
            "- item\n\n  continued\nlazy\n\nAfter.\n",
            "# Heading\n\nParagraph with `code` and **bold**.\n\nNext.\n",
            "Title\n===\n\nAfter the heading.\n",
            "- outer\n  - inner\n\n  after inner\n\nTail.\n",
            "Text\n- list interrupts\n\nNext.\n",
            "a | b\n- | -\n1 | 2\n\nAfter the table.\n",
            "> a\n\nb\n\n> c\n\nAfter the quotes.\n",
            "- a\n\nb\n\n- c\n\nAfter the lists.\n",
            "<details>\n\ncontent\n\n</details>\n\nAfter the HTML block.\n",
            "$$\nx + y\n$$\n\nAfter the math block.\n",
            "- ```\n  code\n\n  more\n  ```\n\nAfter the nested fence.\n",
            "> ```\n> code\n>\n> more\n> ```\n\nAfter the quoted fence.\n",
            "> ```\n> code\n\nplain\n\nAfter the interrupted quote fence.\n",
            "- ```\n  code\n\nplain\n\nAfter the interrupted fence.\n",
        ] {
            assert_streaming_prefixes_match(source);
            assert_in_place_prefixes_match(source);
        }
    }

    #[test]
    fn appending_stream_fragments_matches_a_full_parse() {
        let first_source = "# Title\n\nA **bold** paragraph.\n\n\x60\x60\x60rust\nfn main() {}\n\x60\x60\x60\n\npartial";
        let first_stable_len = stable_prefix_len(first_source);
        assert!(first_stable_len > 0);
        let (first_document, first_stable_blocks) =
            parse_streaming(None, first_source, 0, first_stable_len);
        assert_eq!(first_document, parse(first_source));

        let next_source = format!("{first_source} response\n\n## Next\n");
        let next_stable_len = stable_prefix_len(&next_source);
        let (incremental, _) = parse_streaming(
            Some((&first_document, first_stable_blocks)),
            &next_source,
            first_stable_len,
            next_stable_len,
        );
        assert_eq!(incremental, parse(&next_source));
    }

    #[test]
    fn updating_a_cached_document_matches_a_full_parse() {
        let first_source = "# Title\n\nFirst paragraph.\n\nsecond";
        let first_stable_len = stable_prefix_len(first_source);
        let (mut document, first_stable_blocks) =
            parse_streaming(None, first_source, 0, first_stable_len);

        let next_source = format!("{first_source} paragraph\n\n## Next\n");
        let next_stable_len = stable_prefix_len(&next_source);
        let (stable_blocks, reusable_blocks) = super::update_streaming(
            &mut document,
            &next_source,
            first_stable_len,
            first_stable_blocks,
            next_stable_len,
        );
        assert_eq!(document, parse(&next_source));
        assert!(stable_blocks >= first_stable_blocks);
        assert!(reusable_blocks >= first_stable_blocks);
    }

    #[test]
    fn a_frozen_list_matches_a_full_parse() {
        let first_source = "Intro\n\n- one\n\n- two\n\nAfter\n";
        let first_stable_len = stable_prefix_len(first_source);
        // The boundary before "After" is the first line that proves the list ended.
        assert_eq!(first_stable_len, "Intro\n\n- one\n\n- two\n\n".len());
        let (first_document, first_stable_blocks) =
            parse_streaming(None, first_source, 0, first_stable_len);
        assert_eq!(first_document, parse(first_source));

        let next_source = format!("{first_source}\n- three\n\nTail\n");
        let next_stable_len = stable_prefix_len(&next_source);
        let (incremental, _) = parse_streaming(
            Some((&first_document, first_stable_blocks)),
            &next_source,
            first_stable_len,
            next_stable_len,
        );
        assert_eq!(incremental, parse(&next_source));
    }

    #[test]
    fn utf16_document_shares_source_ranges() {
        let source = "A **bold** 😀 &amp; `code` [link](https://example.com)";
        let wide = HSTRING::from(source);
        let document = super::parse_hstring(&wide);
        assert_eq!(document, parse(source));
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected");
        };
        let Inline::Text(text) = &content[0] else {
            panic!("text expected: {content:?}");
        };
        assert!(
            text.has_shared_segments(),
            "normal text must borrow the HSTRING"
        );
        assert_eq!(text.as_str(), "A ");
        assert!(!text.is_blank());
        assert_eq!(text.char_count(), 2);
        let mut wide = Vec::new();
        text.append_wide(&mut wide);
        assert_eq!(wide, "A ".encode_utf16().collect::<Vec<_>>());
    }

    #[test]
    fn wide_streaming_parse_matches_a_full_parse() {
        let first_source = "😀 Intro

- one

";
        let first_units: Vec<u16> = first_source.encode_utf16().collect();
        let first_stable = stable_prefix_len_wide(&first_units);
        let (first, first_stable_blocks) =
            parse_streaming_wide(None, &first_units, 0, first_stable);

        let next_source = "😀 Intro

- one

- two

中文 **bold**
";
        let next_units: Vec<u16> = next_source.encode_utf16().collect();
        let next_stable = stable_prefix_len_wide(&next_units);
        let (incremental, _) = parse_streaming_wide(
            Some((&first, first_stable_blocks)),
            &next_units,
            first_stable,
            next_stable,
        );
        assert_eq!(incremental, parse_wide(&next_units));
    }

    #[test]
    fn wide_parsing_keeps_text_as_utf16() {
        let source = "😀 **bold** `code`";
        let units: Vec<u16> = source.encode_utf16().collect();
        let document = parse_wide(&units);
        assert_eq!(document, parse(source));
        let Block::Paragraph { content, .. } = &document.blocks[0] else {
            panic!("paragraph expected");
        };
        let Inline::Text(text) = &content[0] else {
            panic!("text expected: {content:?}");
        };
        assert!(text.has_wide_segments(), "streamed text must own UTF-16");
        assert_eq!(text.as_str(), "😀 ");
        assert_eq!(
            document.rendered_wide(),
            "😀 bold code".encode_utf16().collect::<Vec<_>>()
        );
    }

    #[test]
    fn hstring_parse_keeps_raw_html() {
        let source = "<p align=\"center\"><a href=\"x\"><img src=\"a.png\" width=\"90\" height=\"90\"></a></p>\n\n<h1 align=\"center\">Wino Mail</h1>\n\n<p align=\"center\">A native client.</p>\n";
        let document = super::parse_hstring(&HSTRING::from(source));
        assert_eq!(document, parse(source));
        assert!(matches!(
            &document.blocks[1],
            Block::Heading {
                level: 1,
                align: crate::markdown_view::document::Align::Center,
                ..
            }
        ));
    }

    #[test]
    fn a_frozen_blockquote_with_lazy_continuation_matches_a_full_parse() {
        let source = "> quote\nlazy continuation\n\nAfter\n";
        let stable_len = stable_prefix_len(source);
        assert_eq!(stable_len, "> quote\nlazy continuation\n\n".len());
        let (incremental, _) = parse_streaming(None, source, 0, stable_len);
        assert_eq!(incremental, parse(source));
    }
}
