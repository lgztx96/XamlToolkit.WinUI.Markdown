//! DirectWrite text layout and the flat draw list the Direct2D backend consumes.
//!
//! Every paragraph, heading, list item, table cell and code block becomes one
//! `IDWriteTextLayout`; the block pass only decides where each layout sits and which
//! rectangles and lines surround it.

use super::assets::{AssetId, AssetStatus, AssetStore};
use super::document::{Align, Block, Document, Inline, ListItem, Text as DocumentText};
use super::dwrite_text;
use super::image_source::ImageAsset;
use super::theme::{Edges, Palette, Rgba};
use crate::bindings::Windows::Win32::{
    DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use crate::highlight::{self, FontStyle};
use crate::markdown_parse::AdmonitionKind;
use crate::math::MathDisplay;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use windows_core::HSTRING;

pub struct TextSystem {
    dwrite: Option<dwrite_text::System>,
}

impl Default for TextSystem {
    fn default() -> Self {
        Self {
            dwrite: dwrite_text::System::new().ok(),
        }
    }
}

#[derive(Clone)]
pub enum TextLayout {
    /// Shared by lazy snapshots; cloning the layout is a refcount bump.
    DWrite(Rc<dwrite_text::Text>),
    Empty,
}

impl TextLayout {
    pub(crate) fn height(&self) -> f32 {
        match self {
            Self::DWrite(text) => text.height,
            Self::Empty => 0.0,
        }
    }

    pub(crate) fn width(&self) -> f32 {
        match self {
            Self::DWrite(text) => text.width,
            Self::Empty => 0.0,
        }
    }

    pub(crate) fn first_baseline(&self) -> Option<f32> {
        match self {
            Self::DWrite(text) => text.line_baseline_at(0.0),
            Self::Empty => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Decoration(u8);

impl Decoration {
    pub const NONE: Self = Self(0);
    pub const UNDERLINE: Self = Self(0b01);
    pub const STRIKETHROUGH: Self = Self(0b10);

    const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
}

#[derive(Clone)]
pub enum DrawOp {
    Text {
        layout: TextLayout,
        x: f32,
        y: f32,
        text: Arc<Vec<u16>>,
        /// Stable slot-local selection identity.
        slot: usize,
        local_text: usize,
        selectable: bool,
    },
    Fill {
        rect: Rect,
        color: Rgba,
        radius: f32,
    },
    Stroke {
        rect: Rect,
        color: Rgba,
        width: f32,
        radius: f32,
        crisp: bool,
    },
    Line {
        from: (f32, f32),
        to: (f32, f32),
        color: Rgba,
        width: f32,
    },
    Asset {
        id: u64,
        rect: Rect,
        image: Option<Rc<ImageAsset>>,
        math: Option<Rc<MathDisplay>>,
    },
}

#[derive(Clone, Debug)]
pub struct LinkRegion {
    pub url: Arc<str>,
    /// Shared by this link occurrence; pointer identity distinguishes equal URLs.
    pub(crate) source: Arc<str>,
    pub rect: Rect,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutSlot {
    pub block: usize,
    pub op_start: usize,
    pub op_end: usize,
    pub top: f32,
    pub height: f32,
    pub measured: bool,
}

#[derive(Default)]
pub struct DocumentLayout {
    pub height: f32,
    pub ops: Vec<DrawOp>,
    pub links: Vec<LinkRegion>,
    #[cfg(test)]
    pub slots: Vec<LayoutSlot>,
    pub anchors: HashMap<String, f32>,
}

impl DocumentLayout {
    pub fn link_at(&self, x: f32, y: f32) -> Option<&LinkRegion> {
        self.links.iter().find(|link| link.rect.contains(x, y))
    }

    #[cfg(test)]
    pub fn slot_at_y(&self, y: f32) -> Option<usize> {
        let index = self
            .slots
            .partition_point(|slot| slot.top + slot.height <= y);
        (index < self.slots.len()).then_some(index)
    }
}

fn shift_slot_detail(slot: &mut LazySlot, delta: f32) {
    for op in &mut slot.ops {
        match op {
            DrawOp::Text { y, .. } => *y += delta,
            DrawOp::Fill { rect, .. }
            | DrawOp::Stroke { rect, .. }
            | DrawOp::Asset { rect, .. } => {
                rect.y += delta;
            }
            DrawOp::Line { from, to, .. } => {
                from.1 += delta;
                to.1 += delta;
            }
        }
    }
    for link in &mut slot.links {
        link.rect.y += delta;
    }
}

fn draw_op_y_bounds(op: &DrawOp) -> (f32, f32) {
    match op {
        DrawOp::Text { layout, y, .. } => (*y, *y + layout.height()),
        DrawOp::Fill { rect, .. } | DrawOp::Stroke { rect, .. } | DrawOp::Asset { rect, .. } => {
            (rect.y, rect.bottom())
        }
        DrawOp::Line {
            from, to, width, ..
        } => {
            let half = *width * 0.5;
            (from.1.min(to.1) - half, from.1.max(to.1) + half)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Family {
    Named(HSTRING),
    Mono,
}

#[derive(Clone, Debug, PartialEq)]
struct SpanStyle {
    family: Family,
    size: f32,
    weight: u16,
    italic: bool,
    color: Rgba,
    background: Option<Rgba>,
    highlight: Option<Rgba>,
    /// Foreground used by text inside a highlight, so nested links/emphasis cannot
    /// override the selection-highlight text colour.
    highlight_text: Option<Rgba>,
    decoration: Decoration,
    link: Option<Arc<str>>,
    script: Option<dwrite_text::Script>,
    ligatures: bool,
}

impl SpanStyle {}

struct AssetBox {
    index: usize,
    id: u64,
    width: f32,
    height: f32,
    baseline: f32,
    /// Space reserved to the right and below an image box.
    margin_right: f32,
    margin_bottom: f32,
    link: Option<Arc<str>>,
    /// Math supplies a source placeholder; images let DirectWrite insert one.
    placeholder: bool,
    source: Option<Arc<str>>,
}

struct AssetBoxSpec {
    id: u64,
    width: f32,
    height: f32,
    baseline: f32,
    margin_right: f32,
    margin_bottom: f32,
    link: Option<Arc<str>>,
    placeholder: bool,
    source: Option<Arc<str>>,
}

#[derive(Default)]
struct FlatText {
    text: Vec<u16>,
    spans: Vec<(Range<usize>, SpanStyle)>,
    boxes: Vec<AssetBox>,
    pads: Vec<(usize, f32, dwrite_text::PadSide)>,
}

fn wide_is_blank(text: &[u16]) -> bool {
    char::decode_utf16(text.iter().copied()).all(|unit| unit.is_ok_and(char::is_whitespace))
}

impl FlatText {
    fn push(&mut self, text: &str, style: &SpanStyle) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.extend(text.encode_utf16());
        self.push_span(start, style);
    }

    fn push_text(&mut self, text: &DocumentText, style: &SpanStyle) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        text.append_wide(&mut self.text);
        self.push_span(start, style);
    }

    fn push_span(&mut self, start: usize, style: &SpanStyle) {
        let end = self.text.len();
        if end == start {
            return;
        }
        if let Some((range, last)) = self.spans.last_mut()
            && range.end == start
            && last == style
        {
            range.end = end;
            return;
        }
        self.spans.push((start..end, style.clone()));
    }

    fn push_asset(&mut self, asset: AssetBoxSpec) {
        let AssetBoxSpec {
            id,
            width,
            height,
            baseline,
            margin_right,
            margin_bottom,
            link,
            placeholder,
            source,
        } = asset;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let index = self.text.len();
        if placeholder {
            self.text.push(0xFFFC);
        }
        self.boxes.push(AssetBox {
            index,
            id,
            width,
            height,
            baseline: baseline.clamp(0.0, height),
            margin_right: margin_right.max(0.0),
            margin_bottom: margin_bottom.max(0.0),
            link,
            placeholder,
            source,
        });
    }

    fn push_pad(&mut self, width: f32, side: dwrite_text::PadSide) {
        if width > 0.0 {
            self.pads.push((self.text.len(), width, side));
        }
    }

    /// Returns a UTF-16 slice of this flat text with its spans and inline boxes rebased.
    /// A large code block is split into several of these so a scroll only lays out and
    /// paints the chunks that intersect the viewport.
    fn slice(&self, start: usize, end: usize) -> Self {
        let text = self.text[start..end].to_vec();
        // Spans and boxes are pushed in source order, so a chunk only has to look at the
        // intersection instead of filtering every span in a long code block.
        let first = self.spans.partition_point(|(range, _)| range.end <= start);
        let last = self.spans.partition_point(|(range, _)| range.start < end);
        let spans = self.spans[first..last]
            .iter()
            .filter_map(|(range, style)| {
                let from = range.start.max(start);
                let to = range.end.min(end);
                (from < to).then(|| (from - start..to - start, style.clone()))
            })
            .collect();
        let first_box = self.boxes.partition_point(|asset| asset.index < start);
        let last_box = self.boxes.partition_point(|asset| asset.index < end);
        let boxes = self.boxes[first_box..last_box]
            .iter()
            .map(|asset| AssetBox {
                index: asset.index - start,
                id: asset.id,
                width: asset.width,
                height: asset.height,
                baseline: asset.baseline,
                margin_right: asset.margin_right,
                margin_bottom: asset.margin_bottom,
                link: asset.link.clone(),
                placeholder: asset.placeholder,
                source: asset.source.clone(),
            })
            .collect();
        let first_pad = self.pads.partition_point(|(index, _, _)| *index < start);
        let last_pad = self.pads.partition_point(|(index, _, _)| *index < end);
        let pads = self.pads[first_pad..last_pad]
            .iter()
            .map(|(index, width, side)| (index - start, *width, *side))
            .collect();
        Self {
            text,
            spans,
            boxes,
            pads,
        }
    }
}

pub struct LayoutEngine<'a> {
    ts: &'a mut TextSystem,
    palette: &'a Palette,
    assets: &'a AssetStore,
    base_url: &'a str,
    ops: Vec<DrawOp>,
    links: Vec<LinkRegion>,
    y: f32,
    pending_bottom: f32,
    at_start: bool,
    list_depth: usize,
    slot: usize,
    text_in_slot: usize,
    slot_assets: HashSet<AssetId>,
    /// Images in a table cell have no paragraph gap below them; the cell itself is
    /// already vertically centred in the row.
    in_table_cell: bool,
}

pub fn layout_document(
    document: &Document,
    width: f32,
    palette: &Palette,
    assets: &AssetStore,
    base_url: &str,
    ts: &mut TextSystem,
) -> DocumentLayout {
    let width = width.max(1.0);
    let mut engine = LayoutEngine {
        ts,
        palette,
        assets,
        base_url,
        ops: Vec::new(),
        links: Vec::new(),
        y: 0.0,
        pending_bottom: 0.0,
        at_start: true,
        list_depth: 0,
        slot: 0,
        text_in_slot: 0,
        slot_assets: HashSet::new(),
        in_table_cell: false,
    };
    if !document.blocks.is_empty() {
        engine.y = 0.0;
    }
    let base = engine.paragraph_style();
    #[cfg(test)]
    let mut slots = Vec::with_capacity(document.blocks.len());
    let mut block_tops = Vec::with_capacity(document.blocks.len());
    for (block, node) in document.blocks.iter().enumerate() {
        engine.slot = block;
        engine.text_in_slot = 0;
        let op_start = engine.ops.len();
        let block_top = engine.y;
        engine.blocks(std::slice::from_ref(node), 0.0, width, &base);
        let op_end = engine.ops.len();
        let mut top = f32::INFINITY;
        #[cfg(test)]
        let mut bottom = f32::NEG_INFINITY;
        for op in &engine.ops[op_start..op_end] {
            let (op_top, _op_bottom) = draw_op_y_bounds(op);
            top = top.min(op_top);
            #[cfg(test)]
            {
                bottom = bottom.max(_op_bottom);
            }
        }
        let top = if top.is_finite() { top } else { block_top };
        block_tops.push(top);
        #[cfg(test)]
        slots.push(LayoutSlot {
            block,
            op_start,
            op_end,
            top,
            // A block that emitted no draw ops still occupies its layout advance.
            height: if bottom.is_finite() {
                (bottom - top).max(0.0)
            } else {
                (engine.y - block_top).max(0.0)
            },
            measured: true,
        });
    }
    let height = engine.y.max(0.0);
    let mut links = engine.links;
    sort_links(&mut links);
    let anchors = document
        .anchors
        .iter()
        .filter_map(|(id, block)| block_tops.get(*block).map(|top| (id.clone(), *top)))
        .collect();
    DocumentLayout {
        height,
        ops: engine.ops,
        links,
        #[cfg(test)]
        slots,
        anchors,
    }
}

/// Cheap per-block heights for unmeasured lazy slots.
#[cfg(test)]
pub(crate) fn estimate_document_slots(
    document: &Document,
    width: f32,
    palette: &Palette,
) -> Vec<LayoutSlot> {
    let width = width.max(1.0);
    let mut slots = Vec::with_capacity(document.blocks.len());
    let mut top = 0.0;
    for (index, node) in document.blocks.iter().enumerate() {
        let height = estimate_block_height(node, width, palette);
        slots.push(LayoutSlot {
            block: index,
            op_start: 0,
            op_end: 0,
            top,
            height,
            measured: false,
        });
        top += height + block_gap_after(&document.blocks, index, palette);
    }
    slots
}

/// A top-level block's leading margin. Adjacent blocks collapse this with the previous
/// block's bottom margin.
fn block_top_margin(block: &Block, palette: &Palette) -> f32 {
    match block {
        Block::Heading { level, .. } => {
            palette.heading_margins[(*level as usize).clamp(1, 6) - 1].top
        }
        Block::Code { .. } => palette.code_margin.top,
        Block::Quote { .. } => palette.quote_margin.top,
        Block::List { .. } => 0.0,
        Block::Table { .. } => palette.table_margin.top,
        Block::Rule => palette.rule_margin.top,
        Block::Anchor { .. } => 0.0,
        // A tight list item's paragraph contributes no top/bottom margin.
        Block::Paragraph { tight: true, .. } => 0.0,
        Block::Paragraph { .. } => palette.paragraph_margin.top,
    }
}

fn trailing_block_bottom_margin(blocks: &[Block], palette: &Palette) -> f32 {
    blocks
        .iter()
        .rev()
        .find(|block| !matches!(block, Block::Anchor { .. }))
        .map(|block| block_bottom_margin(block, palette))
        .unwrap_or(0.0)
}

fn block_bottom_margin(block: &Block, palette: &Palette) -> f32 {
    match block {
        Block::Heading { level, .. } => {
            palette.heading_margins[(*level as usize).clamp(1, 6) - 1].bottom
        }
        Block::Code { .. } => palette.code_margin.bottom.max(palette.paragraph_spacing),
        Block::Quote { blocks, .. } => {
            let margin = palette.quote_margin.bottom.max(palette.paragraph_spacing);
            if palette.quote_padding.bottom > 0.0 {
                margin
            } else {
                margin.max(trailing_block_bottom_margin(blocks, palette))
            }
        }
        Block::List { items, .. } => palette.list_spacing.max(
            items
                .last()
                .map(|item| trailing_block_bottom_margin(&item.blocks, palette))
                .unwrap_or(0.0),
        ),
        Block::Table { .. } => palette.table_margin.bottom.max(palette.paragraph_spacing),
        Block::Rule => palette.rule_margin.bottom,
        Block::Anchor { .. } => 0.0,
        Block::Paragraph { tight: true, .. } => 0.0,
        Block::Paragraph { .. } => palette.paragraph_margin.bottom + palette.paragraph_spacing,
    }
}

/// Collapsed gap after a block, skipping transparent anchors.
fn block_gap_after(blocks: &[Block], index: usize, palette: &Palette) -> f32 {
    let Some(block) = blocks.get(index) else {
        return 0.0;
    };
    if matches!(block, Block::Anchor { .. }) {
        return 0.0;
    }
    let next = blocks[index + 1..]
        .iter()
        .find(|next| !matches!(next, Block::Anchor { .. }));
    collapsed_gap(block, next, palette)
}

fn collapsed_gap(block: &Block, next: Option<&Block>, palette: &Palette) -> f32 {
    let bottom = block_bottom_margin(block, palette).max(0.0);
    match next {
        Some(next) => bottom.max(block_top_margin(next, palette).max(0.0)),
        None => 0.0,
    }
}

fn estimate_block_sequence(blocks: &[Block], width: f32, palette: &Palette) -> f32 {
    let mut total = blocks
        .iter()
        .find(|block| !matches!(block, Block::Anchor { .. }))
        .map(|block| block_top_margin(block, palette).max(0.0))
        .unwrap_or(0.0);
    for (index, block) in blocks.iter().enumerate() {
        total += estimate_block_height(block, width, palette);
        total += block_gap_after(blocks, index, palette);
    }
    total
}

fn estimate_list_item_gap(item: &ListItem, palette: &Palette) -> f32 {
    trailing_block_bottom_margin(&item.blocks, palette)
        .max(0.0)
        .max(4.0)
}

fn estimate_block_height(block: &Block, width: f32, palette: &Palette) -> f32 {
    let base_line_height = if palette.paragraph_line_height > 0.0 {
        palette.paragraph_line_height
    } else {
        palette.base_size * 1.3
    };
    // Only content height: the slot model keeps margins in `gap_after`, and including
    // them here made estimates taller than the measured slot, so promotion moved the
    // suffix and the document height on every visit.
    match block {
        Block::Paragraph { content, .. } => estimate_inline_height(
            content,
            leading_float_estimate_width(content, width),
            palette,
            palette.base_size,
        )
        .max(leading_float_height(content)),
        Block::Heading { level, content, .. } => {
            let index = (*level as usize).clamp(1, 6) - 1;
            estimate_inline_height(
                content,
                leading_float_estimate_width(content, width),
                palette,
                palette.heading_sizes[index],
            )
            .max(leading_float_height(content))
        }
        Block::Code { text, .. } => {
            if text.is_empty() {
                0.0
            } else {
                let lines = text.lines().count().max(1);
                lines as f32 * (palette.base_size * 1.618) + palette.code_padding.vertical()
            }
        }
        Block::Quote { kind, blocks } => {
            let inner_width = (width
                - palette.quote_border_thickness.left.max(0.0)
                - palette.quote_padding.horizontal())
            .max(1.0);
            estimate_block_sequence(blocks, inner_width, palette)
                + if palette.quote_padding.bottom > 0.0 && kind.is_none() {
                    trailing_block_bottom_margin(blocks, palette)
                } else {
                    0.0
                }
                + palette.quote_padding.vertical()
                + if kind.is_some() {
                    base_line_height
                } else {
                    0.0
                }
        }
        Block::List { items, .. } => {
            let inner_width = (width - palette.gutter_width).max(1.0);
            let mut content = 0.0;
            for (index, item) in items.iter().enumerate() {
                content += estimate_block_sequence(&item.blocks, inner_width, palette);
                if index + 1 < items.len() {
                    content += estimate_list_item_gap(item, palette);
                }
            }
            content
        }
        Block::Table {
            header_rows, rows, ..
        } => {
            let lines = (*header_rows + rows.len()).max(1) as f32;
            lines * (base_line_height + palette.table_cell_padding.vertical())
        }
        Block::Rule => palette.rule_thickness.max(0.0),
        Block::Anchor { .. } => 0.0,
    }
}

fn estimate_inline_height(content: &[Inline], width: f32, palette: &Palette, size: f32) -> f32 {
    let characters = inline_text_len(content).max(1) as f32;
    let characters_per_line = (width / (size * 0.55).max(1.0)).max(1.0);
    let lines = (characters / characters_per_line).ceil().max(1.0);
    let line_height = if palette.paragraph_line_height > 0.0 {
        palette.paragraph_line_height
    } else {
        size * 1.3
    };
    lines * line_height
}

/// Until promoted, only the estimated height is known.
pub(crate) struct LazySlot {
    pub block: usize,
    pub top: f32,
    pub height: f32,
    pub gap_after: f32,
    pub measured: bool,
    pub ops: Vec<DrawOp>,
    pub links: Vec<LinkRegion>,
    pub assets: HashSet<AssetId>,
}

pub(crate) struct LazyLayout {
    pub width: f32,
    pub height: f32,
    pub slots: Vec<LazySlot>,
    /// Slots with retained detail, in document order.
    measured: BTreeSet<usize>,
    /// The exact document these slots were estimated/updated from. A scroll repaint can
    /// run before the render that consumes a newly parsed document; combining the new
    /// block indices with these slots is invalid.
    document: Option<Rc<Document>>,
}

impl LazyLayout {
    /// Records the document identity the slots belong to. Called by a render that
    /// already owns the document `Rc`, after creating or updating the lazy layout.
    pub fn attach_document(&mut self, document: &Rc<Document>) {
        self.document = Some(Rc::clone(document));
    }

    pub fn belongs_to(&self, document: &Document) -> bool {
        self.document
            .as_ref()
            .is_some_and(|attached| std::ptr::eq(Rc::as_ptr(attached), document))
    }

    pub fn document(&self) -> Option<&Rc<Document>> {
        self.document.as_ref()
    }

    pub fn estimate(document: &Document, width: f32, palette: &Palette) -> Self {
        let width = width.max(1.0);
        let mut slots = Vec::with_capacity(document.blocks.len());
        let mut top = 0.0;
        for (index, node) in document.blocks.iter().enumerate() {
            let height = estimate_block_height(node, width, palette);
            let gap_after = block_gap_after(&document.blocks, index, palette);
            slots.push(LazySlot {
                block: index,
                top,
                height,
                gap_after,
                measured: false,
                ops: Vec::new(),
                links: Vec::new(),
                assets: HashSet::new(),
            });
            top += height + gap_after;
        }
        let height = slots
            .last()
            .map(|slot| slot.top + slot.height)
            .unwrap_or(0.0);
        Self {
            width,
            height,
            slots,
            measured: BTreeSet::new(),
            document: None,
        }
    }

    /// Reuses measured slots for the unchanged top-level prefix.
    pub fn update_document(&mut self, previous: &Document, document: &Document, palette: &Palette) {
        let reusable = previous
            .blocks
            .iter()
            .zip(&document.blocks)
            .take_while(|(old, new)| old == new)
            .count();
        self.update_document_prefix(document, reusable, palette);
    }

    pub fn update_document_prefix(
        &mut self,
        document: &Document,
        preserve_blocks: usize,
        palette: &Palette,
    ) {
        let reusable = preserve_blocks
            .min(self.slots.len())
            .min(document.blocks.len());
        self.slots.truncate(reusable);
        // Discard measured bookkeeping for the dropped tail.
        let _ = self.measured.split_off(&reusable);

        // Only the final retained gap can change when the tail is replaced.
        let mut top = 0.0;
        if reusable > 0 {
            let last_non_anchor = (0..reusable)
                .rev()
                .find(|index| !matches!(&document.blocks[*index], Block::Anchor { .. }));
            if let Some(start) = last_non_anchor {
                if start > 0 {
                    let previous = &self.slots[start - 1];
                    top = previous.top + previous.height + previous.gap_after;
                }
                for (offset, slot) in self.slots[start..reusable].iter_mut().enumerate() {
                    let index = start + offset;
                    let old_top = slot.top;
                    slot.top = top;
                    slot.gap_after = block_gap_after(&document.blocks, index, palette);
                    let delta = top - old_top;
                    if slot.measured && delta.abs() > 0.01 {
                        shift_slot_detail(slot, delta);
                    }
                    top += slot.height + slot.gap_after;
                }
            } else {
                let last = self.slots.last().expect("the retained prefix is non-empty");
                top = last.top + last.height + last.gap_after;
            }
        }

        for index in reusable..document.blocks.len() {
            let height = estimate_block_height(&document.blocks[index], self.width, palette);
            let gap_after = block_gap_after(&document.blocks, index, palette);
            self.slots.push(LazySlot {
                block: index,
                top,
                height,
                gap_after,
                measured: false,
                ops: Vec::new(),
                links: Vec::new(),
                assets: HashSet::new(),
            });
            top += height + gap_after;
        }
        self.height = self
            .slots
            .last()
            .map(|slot| slot.top + slot.height)
            .unwrap_or(0.0);
    }

    /// Invalidates measured slots that reference one of `assets`.
    pub fn invalidate_assets(
        &mut self,
        document: &Document,
        palette: &Palette,
        assets: &HashSet<AssetId>,
    ) -> usize {
        if assets.is_empty() {
            return 0;
        }
        let mut top = 0.0;
        let mut invalidated = 0;
        let mut cleared = Vec::new();
        for (index, (slot, block)) in self.slots.iter_mut().zip(&document.blocks).enumerate() {
            let old_top = slot.top;
            let affected = !slot.assets.is_disjoint(assets);
            if affected {
                slot.height = estimate_block_height(block, self.width, palette);
                if slot.measured {
                    cleared.push(index);
                }
                slot.measured = false;
                slot.ops.clear();
                slot.links.clear();
                invalidated += 1;
            }
            slot.top = top;
            if slot.measured {
                let delta = slot.top - old_top;
                if delta.abs() > 0.01 {
                    shift_slot_detail(slot, delta);
                }
            }
            top += slot.height + slot.gap_after;
        }
        for index in cleared {
            self.measured.remove(&index);
        }
        self.height = self
            .slots
            .last()
            .map(|slot| slot.top + slot.height)
            .unwrap_or(0.0);
        invalidated
    }

    /// Re-estimates measured slots for a new width.
    pub fn reflow_width(&mut self, document: &Document, width: f32, palette: &Palette) {
        self.width = width.max(1.0);
        self.measured.clear();
        let mut top = 0.0;
        for (index, (slot, block)) in self.slots.iter_mut().zip(&document.blocks).enumerate() {
            let height = estimate_block_height(block, self.width, palette);
            let gap_after = block_gap_after(&document.blocks, index, palette);
            slot.top = top;
            slot.height = height;
            slot.gap_after = gap_after;
            slot.measured = false;
            slot.ops.clear();
            slot.links.clear();
            // Asset dependencies are content-based, not width-based. Keep them so
            // loads completing after reflow can still invalidate off-screen slots.
            top += height + gap_after;
        }
        self.height = self
            .slots
            .last()
            .map(|slot| slot.top + slot.height)
            .unwrap_or(0.0);
    }

    /// Promotes the viewport and returns its flat draw list.
    #[cfg(test)]
    pub fn snapshot(
        &mut self,
        document: &Document,
        palette: &Palette,
        assets: &AssetStore,
        base_url: &str,
        ts: &mut TextSystem,
        viewport: ViewportSpec,
    ) -> DocumentLayout {
        let ViewportSpec {
            scroll_y,
            height: viewport_height,
            overscan,
        } = viewport;
        self.snapshot_keep(
            document,
            palette,
            assets,
            base_url,
            ts,
            scroll_y,
            viewport_height,
            overscan,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn snapshot_keep(
        &mut self,
        document: &Document,
        palette: &Palette,
        assets: &AssetStore,
        base_url: &str,
        ts: &mut TextSystem,
        scroll_y: f32,
        viewport_height: f32,
        overscan: f32,
        keep: Option<(usize, usize)>,
    ) -> DocumentLayout {
        self.promote_for_snapshot(
            document,
            palette,
            assets,
            base_url,
            ts,
            scroll_y,
            viewport_height,
            overscan,
            keep,
        );
        self.measured_snapshot()
    }

    /// Builds the draw list from measured slots without layout changes.
    pub fn measured_snapshot(&self) -> DocumentLayout {
        // The measured set is bounded by the trim window and the selection range; the
        // renderer still culls by viewport, while copy sees the preserved selection.
        // Anchors are resolved on demand from the lazy slots by `anchor_position`; building
        // a String-keyed map here would make every scroll clone every heading id.
        let mut ops = Vec::new();
        let mut links = Vec::new();
        for index in &self.measured {
            let Some(slot) = self.slots.get(*index) else {
                continue;
            };
            ops.extend(slot.ops.iter().cloned());
            links.extend(slot.links.iter().cloned());
        }
        DocumentLayout {
            height: self.height,
            ops,
            links,
            #[cfg(test)]
            slots: Vec::new(),
            anchors: HashMap::new(),
        }
    }

    /// Resolves an in-page anchor from the current slot positions.
    pub fn anchor_position(&self, document: &Document, id: &str) -> Option<f32> {
        let block = *document.anchors.get(id)?;
        self.slots.get(block).map(|slot| slot.top)
    }

    pub fn slot_range(&self, top: f32, bottom: f32) -> Option<(usize, usize)> {
        if self.slots.is_empty() || bottom <= top {
            return None;
        }
        let first = self
            .slots
            .partition_point(|slot| slot.top + slot.height <= top);
        let last = self.slots.partition_point(|slot| slot.top < bottom);
        (first < last).then_some((first, last - 1))
    }

    #[cfg(test)]
    pub fn promote(
        &mut self,
        index: usize,
        document: &Document,
        palette: &Palette,
        assets: &AssetStore,
        base_url: &str,
        ts: &mut TextSystem,
    ) -> bool {
        let Some(slot) = self.slots.get(index) else {
            return false;
        };
        if slot.measured {
            return false;
        }
        let top = slot.top;
        let old_height = slot.height;
        let block = slot.block;
        let layout = layout_slot(
            index,
            &document.blocks[block],
            top,
            self.width,
            SlotResources {
                palette,
                assets,
                base_url,
                ts,
            },
        );
        let delta = layout.height - old_height;
        let slot = &mut self.slots[index];
        slot.ops = layout.ops;
        slot.links = layout.links;
        slot.assets = layout.assets;
        slot.height = layout.height;
        slot.measured = true;
        for later in &mut self.slots[index + 1..] {
            later.top += delta;
            if later.measured {
                shift_slot_detail(later, delta);
            }
        }
        self.measured.insert(index);
        self.height = self
            .slots
            .last()
            .map(|slot| slot.top + slot.height)
            .unwrap_or(0.0);
        true
    }

    /// Promotes a range once instead of shifting the suffix per slot.
    #[allow(clippy::too_many_arguments)]
    fn promote_range(
        &mut self,
        first: usize,
        last: usize,
        document: &Document,
        palette: &Palette,
        assets: &AssetStore,
        base_url: &str,
        ts: &mut TextSystem,
    ) -> usize {
        if first > last || first >= self.slots.len() {
            return 0;
        }
        let last = last.min(self.slots.len() - 1);
        if (first..=last).all(|index| self.slots[index].measured) {
            return 0;
        }
        let suffix = last + 1;
        let old_suffix_top = self.slots.get(suffix).map(|slot| slot.top);
        let mut top = self.slots[first].top;
        let mut promoted = 0;
        for index in first..=last {
            let old_top = self.slots[index].top;
            if self.slots[index].measured {
                self.slots[index].top = top;
                let delta = top - old_top;
                if delta.abs() > 0.01 {
                    shift_slot_detail(&mut self.slots[index], delta);
                }
            } else {
                let block_index = self.slots[index].block;
                let Some(block) = document.blocks.get(block_index) else {
                    // A lazy layout should always belong to the document passed here (see
                    // `belongs_to`); skip instead of panicking if a caller violates it.
                    continue;
                };
                let layout = layout_slot(
                    index,
                    block,
                    top,
                    self.width,
                    SlotResources {
                        palette,
                        assets,
                        base_url,
                        ts,
                    },
                );
                let slot = &mut self.slots[index];
                slot.top = top;
                slot.ops = layout.ops;
                slot.links = layout.links;
                slot.assets = layout.assets;
                slot.height = layout.height;
                slot.measured = true;
                self.measured.insert(index);
                promoted += 1;
            }
            let slot = &self.slots[index];
            top = slot.top + slot.height + slot.gap_after;
        }
        if let Some(old_suffix_top) = old_suffix_top {
            let delta = top - old_suffix_top;
            if delta.abs() > 0.01 {
                for slot in &mut self.slots[suffix..] {
                    slot.top += delta;
                    if slot.measured {
                        shift_slot_detail(slot, delta);
                    }
                }
            }
        }
        self.height = self
            .slots
            .last()
            .map(|slot| slot.top + slot.height)
            .unwrap_or(0.0);
        promoted
    }

    /// Drops off-screen slot detail while keeping measured heights.
    pub fn trim_details(
        &mut self,
        scroll_y: f32,
        viewport_height: f32,
        keep_screens: f32,
        protect: Option<(usize, usize)>,
    ) -> usize {
        let keep_top = scroll_y - keep_screens * viewport_height;
        let keep_bottom = scroll_y + viewport_height + keep_screens * viewport_height;
        let mut trimmed = 0;
        let mut cleared = Vec::new();
        for index in self.measured.iter().copied().collect::<Vec<_>>() {
            if protect.is_some_and(|(first, last)| index >= first && index <= last) {
                continue;
            }
            let slot = &mut self.slots[index];
            if slot.measured && (slot.top + slot.height < keep_top || slot.top > keep_bottom) {
                slot.measured = false;
                slot.ops.clear();
                slot.links.clear();
                // Keep asset dependencies so a completion can invalidate this slot's
                // retained height even while its draw details are trimmed.
                cleared.push(index);
                trimmed += 1;
            }
        }
        for index in cleared {
            self.measured.remove(&index);
        }
        trimmed
    }

    /// Promotes all slots in one pass.
    #[cfg(test)]
    pub fn promote_all(
        &mut self,
        document: &Document,
        palette: &Palette,
        assets: &AssetStore,
        base_url: &str,
        ts: &mut TextSystem,
    ) {
        let mut top = 0.0;
        for index in 0..self.slots.len() {
            let block = self.slots[index].block;
            let layout = layout_slot(
                index,
                &document.blocks[block],
                top,
                self.width,
                SlotResources {
                    palette,
                    assets,
                    base_url,
                    ts,
                },
            );
            let slot = &mut self.slots[index];
            slot.top = top;
            slot.height = layout.height;
            slot.measured = true;
            slot.ops = layout.ops;
            slot.links = layout.links;
            slot.assets = layout.assets;
            self.measured.insert(index);
            top += slot.height + slot.gap_after;
        }
        self.height = self
            .slots
            .last()
            .map(|slot| slot.top + slot.height)
            .unwrap_or(0.0);
    }

    pub fn promote_visible(
        &mut self,
        document: &Document,
        palette: &Palette,
        assets: &AssetStore,
        base_url: &str,
        ts: &mut TextSystem,
        viewport: ViewportSpec,
    ) -> usize {
        let ViewportSpec {
            scroll_y,
            height: viewport_height,
            overscan,
        } = viewport;
        let mut promoted = 0;
        loop {
            // Promotion changes slot heights and shifts the suffix. Recompute the range
            // after every pass so a fast scroll cannot leave part of the viewport
            // estimated and therefore blank.
            let max_scroll = (self.height - viewport_height).max(0.0);
            let scroll_y = scroll_y.clamp(0.0, max_scroll);
            let Some((first, last)) =
                self.slot_range(scroll_y - overscan, scroll_y + viewport_height + overscan)
            else {
                break;
            };
            let last = last.min(self.slots.len().saturating_sub(1));
            if (first..=last).all(|index| self.slots[index].measured) {
                break;
            }
            let promoted_now =
                self.promote_range(first, last, document, palette, assets, base_url, ts);
            if promoted_now == 0 {
                break;
            }
            promoted += promoted_now;
        }
        promoted
    }

    /// Promotes the viewport and optional selection range.
    #[allow(clippy::too_many_arguments)]
    pub fn promote_for_snapshot(
        &mut self,
        document: &Document,
        palette: &Palette,
        assets: &AssetStore,
        base_url: &str,
        ts: &mut TextSystem,
        scroll_y: f32,
        viewport_height: f32,
        overscan: f32,
        keep: Option<(usize, usize)>,
    ) -> usize {
        let mut promoted = self.promote_visible(
            document,
            palette,
            assets,
            base_url,
            ts,
            ViewportSpec {
                scroll_y,
                height: viewport_height,
                overscan,
            },
        );
        if let Some((first, last)) = keep {
            promoted += self.promote_range(
                first,
                last.min(self.slots.len().saturating_sub(1)),
                document,
                palette,
                assets,
                base_url,
                ts,
            );
        }
        promoted
    }
}

struct ParagraphOptions {
    margin: Edges,
    alignment: DWRITE_TEXT_ALIGNMENT,
    line_height: f32,
}

struct TableSpec<'a> {
    alignments: &'a [Align],
    header_rows: usize,
    rows: &'a [Vec<Vec<Inline>>],
    widths: &'a [Option<f32>],
}

#[derive(Clone, Copy)]
pub(crate) struct ViewportSpec {
    scroll_y: f32,
    height: f32,
    overscan: f32,
}

pub(crate) struct SlotResources<'a> {
    pub palette: &'a Palette,
    pub assets: &'a AssetStore,
    pub base_url: &'a str,
    pub ts: &'a mut TextSystem,
}

/// One top-level block at `top`; gaps stay outside the slot.
pub(crate) struct SlotLayout {
    pub ops: Vec<DrawOp>,
    pub links: Vec<LinkRegion>,
    pub height: f32,
    pub assets: HashSet<AssetId>,
}

pub(crate) fn layout_slot(
    slot: usize,
    block: &Block,
    top: f32,
    width: f32,
    resources: SlotResources<'_>,
) -> SlotLayout {
    let width = width.max(1.0);
    let mut engine = LayoutEngine {
        ts: resources.ts,
        palette: resources.palette,
        assets: resources.assets,
        base_url: resources.base_url,
        ops: Vec::new(),
        links: Vec::new(),
        y: top,
        pending_bottom: 0.0,
        // A slot starts at its content top; the spacing before it belongs to the gap
        // between slots, not to this block's margins.
        at_start: true,
        list_depth: 0,
        slot,
        text_in_slot: 0,
        slot_assets: HashSet::new(),
        in_table_cell: false,
    };
    let base = engine.paragraph_style();
    engine.blocks(std::slice::from_ref(block), 0.0, width, &base);
    let mut links = engine.links;
    sort_links(&mut links);
    let mut bottom = engine.y;
    for op in &engine.ops {
        bottom = bottom.max(draw_op_y_bounds(op).1);
    }
    SlotLayout {
        ops: engine.ops,
        links,
        height: (bottom - top).max(0.0),
        assets: engine.slot_assets,
    }
}

fn sort_links(links: &mut [LinkRegion]) {
    links.sort_by(|a, b| {
        (a.rect.y)
            .partial_cmp(&b.rect.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.rect
                    .x
                    .partial_cmp(&b.rect.x)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
}

const FLOAT_GAP: f32 = 12.0;
/// A 4 DIP bottom margin on Markdown images. Our 24 DIP paragraph line height would
/// absorb 4 DIP, so 5 DIP makes the inline box expand the line and leaves a visible gap.
const IMAGE_GAP: f32 = 5.0;
/// The markdown soft break already contributes a space between badges, so no extra
/// right margin is added.
const IMAGE_RIGHT_GAP: f32 = 0.0;

/// XAML `InlineCodePadding` is `4,1,4,0`; the horizontal part is reserved in the text
/// layout so the chip cannot cover the glyphs on either side (CJK text has no spaces).
pub(crate) const INLINE_CODE_PADDING_X: f32 = 4.0;
/// Vertical padding plus the border, measured from the glyph ink box.
const INLINE_CODE_PADDING_Y: f32 = 2.0;
const INLINE_CODE_BORDER: f32 = 1.0;
const INLINE_CODE_RADIUS: f32 = 2.0;

struct FloatSpec {
    url: String,
    width: Option<f32>,
    height: Option<f32>,
    align: Align,
    link: Option<String>,
}

fn leading_float(content: &[Inline]) -> Option<(FloatSpec, usize)> {
    let mut index = 0;
    while let Some(Inline::Text(text)) = content.get(index) {
        if text.is_blank() {
            index += 1;
        } else {
            return None;
        }
    }
    match content.get(index)? {
        Inline::Image {
            url,
            width,
            height,
            align: Some(align @ (Align::Left | Align::Right)),
            ..
        } => Some((
            FloatSpec {
                url: url.clone(),
                width: *width,
                height: *height,
                align: *align,
                link: None,
            },
            index + 1,
        )),
        Inline::Link { url, content } => {
            let mut inner = 0;
            while let Some(Inline::Text(text)) = content.get(inner) {
                if text.is_blank() {
                    inner += 1;
                } else {
                    return None;
                }
            }
            let Inline::Image {
                url: source,
                width,
                height,
                align: Some(align @ (Align::Left | Align::Right)),
                ..
            } = content.get(inner)?
            else {
                return None;
            };
            Some((
                FloatSpec {
                    url: source.clone(),
                    width: *width,
                    height: *height,
                    align: *align,
                    link: Some(url.clone()),
                },
                index + 1,
            ))
        }
        _ => None,
    }
}

fn leading_float_height(content: &[Inline]) -> f32 {
    leading_float(content)
        .and_then(|(float, _)| float.height)
        .unwrap_or(0.0)
        .max(0.0)
}

fn leading_float_estimate_width(content: &[Inline], width: f32) -> f32 {
    leading_float(content)
        .and_then(|(float, _)| float.width)
        .filter(|float_width| *float_width > 0.0 && *float_width + FLOAT_GAP < width)
        .map(|float_width| (width - float_width - FLOAT_GAP).max(1.0))
        .unwrap_or(width)
}

fn inline_text_len(content: &[Inline]) -> usize {
    content
        .iter()
        .map(|inline| match inline {
            Inline::Text(text) => text.char_count(),
            Inline::Code(text) => text.chars().count(),
            Inline::Math { tex, .. } => tex.chars().count(),
            Inline::Link { content, .. }
            | Inline::Strong(content)
            | Inline::Emphasis(content)
            | Inline::Strike(content)
            | Inline::Superscript(content)
            | Inline::Subscript(content)
            | Inline::Mark(content) => inline_text_len(content),
            Inline::Image { alt, .. } => alt.chars().count(),
            Inline::SoftBreak | Inline::HardBreak => 1,
        })
        .sum()
}

struct BuildOptions<'a> {
    max_width: f32,
    alignment: DWRITE_TEXT_ALIGNMENT,
    palette: &'a Palette,
    break_words: bool,
    line_height: f32,
}

impl LayoutEngine<'_> {
    fn build_layout(
        &mut self,
        flat: &FlatText,
        base: &SpanStyle,
        max_width: f32,
        alignment: DWRITE_TEXT_ALIGNMENT,
        break_words: bool,
        line_height: f32,
    ) -> TextLayout {
        build_layout(
            self.ts,
            flat,
            base,
            BuildOptions {
                max_width,
                alignment,
                palette: self.palette,
                break_words,
                line_height,
            },
        )
    }

    fn flatten_table_cell(
        &mut self,
        content: &[Inline],
        style: &SpanStyle,
        max_width: f32,
        out: &mut FlatText,
    ) {
        let previous = self.in_table_cell;
        self.in_table_cell = true;
        self.flatten(content, style, max_width, out);
        self.in_table_cell = previous;
    }

    fn paragraph_style(&self) -> SpanStyle {
        SpanStyle {
            family: Family::Named(self.palette.font_family.clone()),
            size: self.palette.base_size,
            weight: 400,
            italic: false,
            color: self.palette.text,
            background: None,
            highlight: None,
            highlight_text: None,
            decoration: Decoration::NONE,
            link: None,
            script: None,
            ligatures: false,
        }
    }

    /// Starts a block, collapsing margins like CSS.
    fn begin_block(&mut self, top: f32) {
        let top = if self.at_start { 0.0 } else { top.max(0.0) };
        self.y += self.pending_bottom.max(top);
        self.pending_bottom = 0.0;
        self.at_start = false;
    }

    fn end_block(&mut self, bottom: f32) {
        self.pending_bottom = self.pending_bottom.max(bottom.max(0.0));
    }

    fn blocks(&mut self, blocks: &[Block], x: f32, width: f32, base: &SpanStyle) {
        for block in blocks {
            match block {
                Block::Paragraph {
                    content,
                    align,
                    tight,
                } => {
                    self.paragraph(content, x, width, base, *align, *tight);
                }
                Block::Heading {
                    level,
                    content,
                    align,
                } => {
                    let index = (*level as usize).clamp(1, 6) - 1;
                    let mut style = base.clone();
                    style.size = self.palette.heading_sizes[index];
                    style.weight = self.palette.heading_weights[index];
                    style.color = self.palette.heading_colors[index];
                    self.paragraph_with_margin(
                        content,
                        x,
                        width,
                        &style,
                        ParagraphOptions {
                            margin: self.palette.heading_margins[index],
                            alignment: text_alignment(*align),
                            line_height: style.size * 1.25,
                        },
                    );
                }
                Block::Code { language, text } => {
                    if let Some(id) = self.mermaid_asset(language, text) {
                        self.asset_block(id, x, width);
                    } else {
                        self.code_block(language, text, x, width);
                    }
                }
                Block::Quote { kind, blocks } => {
                    self.quote(*kind, blocks, x, width, base);
                }
                Block::List {
                    ordered,
                    start,
                    items,
                } => {
                    self.list(*ordered, *start, items, x, width, base);
                }
                Block::Table {
                    alignments,
                    header_rows,
                    rows,
                    widths,
                    align,
                } => {
                    self.table(
                        TableSpec {
                            alignments,
                            header_rows: *header_rows,
                            rows,
                            widths,
                        },
                        *align,
                        x,
                        width,
                        base,
                    );
                }
                Block::Rule => {
                    let margin = self.palette.rule_margin;
                    let thickness = self.palette.rule_thickness.max(0.0);
                    self.begin_block(margin.top);
                    if thickness > 0.0 {
                        let x = x + margin.left;
                        let width = (width - margin.horizontal()).max(1.0);
                        self.ops.push(DrawOp::Line {
                            from: (x, self.y),
                            to: (x + width, self.y),
                            color: self.palette.rule,
                            width: thickness,
                        });
                    }
                    self.y += thickness;
                    self.end_block(margin.bottom);
                }
                Block::Anchor { .. } => {}
            }
        }
    }

    fn paragraph(
        &mut self,
        content: &[Inline],
        x: f32,
        width: f32,
        base: &SpanStyle,
        align: Align,
        tight: bool,
    ) {
        // md4c does not emit a paragraph block for a tight list item's text. The folded
        // paragraph keeps the item gap but must not add a paragraph margin of its own.
        let mut margin = if tight {
            Edges::default()
        } else {
            self.palette.paragraph_margin
        };
        if !tight {
            margin.bottom += self.palette.paragraph_spacing;
        }
        self.paragraph_with_margin(
            content,
            x,
            width,
            base,
            ParagraphOptions {
                margin,
                alignment: text_alignment(align),
                line_height: self.palette.paragraph_line_height,
            },
        );
    }

    fn paragraph_with_margin(
        &mut self,
        content: &[Inline],
        x: f32,
        width: f32,
        base: &SpanStyle,
        options: ParagraphOptions,
    ) {
        let ParagraphOptions {
            margin,
            alignment,
            line_height,
        } = options;
        let x = x + margin.left;
        let width = (width - margin.horizontal()).max(1.0);
        // An HTML image with align=left/right floats beside this block. The parse pass
        // moves it to the front of the block; reserve a column for it and lay the text
        // in the remaining width. This is the README logo-beside-title pattern.
        let original_content = content;
        let (float, mut content) = match leading_float(content) {
            Some((float, skip)) => (Some(float), &content[skip..]),
            None => (None, content),
        };
        let mut float_id = None;
        let mut float_box = None;
        if let Some(float) = &float {
            let target = AssetStore::image_target(&float.url, float.width, float.height);
            let id = AssetStore::image_id(&float.url, self.base_url, target);
            self.slot_assets.insert(id);
            float_id = Some(id);
            if let Some((box_width, box_height)) = self.float_size(float, id, width)
                && box_width + FLOAT_GAP < width
            {
                float_box = Some((box_width, box_height));
            }
        }
        if float_box.is_none() {
            // The column does not fit (narrow window) or the image has no known size
            // yet. Keep the image in the normal inline flow rather than dropping it.
            content = original_content;
        }
        let (content_x, content_width) = match (&float, float_box) {
            (Some(float), Some((box_width, _))) => {
                let text_width = (width - box_width - FLOAT_GAP).max(1.0);
                if float.align == Align::Left {
                    (x + box_width + FLOAT_GAP, text_width)
                } else {
                    (x, text_width)
                }
            }
            _ => (x, width),
        };
        let mut flat = FlatText::default();
        self.flatten(content, base, content_width, &mut flat);
        let has_text = !wide_is_blank(&flat.text) || !flat.boxes.is_empty();
        let layout = has_text
            .then(|| self.build_layout(&flat, base, content_width, alignment, false, line_height));
        if layout.is_none() && float_box.is_none() {
            return;
        }
        self.begin_block(margin.top);
        let top = self.y;
        let mut float_height = 0.0;
        if let (Some((box_width, box_height)), Some(id)) = (float_box, float_id)
            && let Some(float) = &float
        {
            float_height = box_height;
            let float_x = if float.align == Align::Left {
                x
            } else {
                x + width - box_width
            };
            self.emit_float_image(
                id,
                Rect {
                    x: float_x,
                    y: top,
                    width: box_width,
                    height: box_height,
                },
                float.link.clone(),
            );
        }
        let text_height = layout.map_or(0.0, |layout| {
            let height = layout.height();
            self.emit_text(layout, content_x, top, flat.text);
            height
        });
        self.y = top + text_height.max(float_height);
        self.end_block(margin.bottom);
    }

    fn float_size(&self, float: &FloatSpec, id: AssetId, width: f32) -> Option<(f32, f32)> {
        let width_cap = if self.palette.image_max_width > 0.0 {
            width.min(self.palette.image_max_width)
        } else {
            width
        };
        let asset = self.assets.get(id)?;
        if asset.status == AssetStatus::Failed {
            return None;
        }
        if asset.status == AssetStatus::Loading && (asset.size.0 <= 0.0 || asset.size.1 <= 0.0) {
            let width = float.width?;
            let height = float.height?;
            return Some((width.min(width_cap), height));
        }
        fit_image(
            asset.size,
            asset.image.as_ref().map(|image| {
                let (width, height) = image.pixel_size();
                (width as f32, height as f32)
            }),
            float.width,
            float.height,
            width_cap,
            self.palette.image_max_height,
        )
    }

    fn emit_float_image(&mut self, id: AssetId, rect: Rect, link: Option<String>) {
        let Some(asset) = self.assets.get(id) else {
            return;
        };
        let image = asset.image.clone();
        self.ops.push(DrawOp::Asset {
            id,
            rect,
            image,
            math: asset.math.clone(),
        });
        if let Some(url) = link {
            let url: Arc<str> = Arc::from(url);
            self.links.push(LinkRegion {
                url: Arc::clone(&url),
                source: url,
                rect,
            });
        }
    }

    fn mermaid_asset(&mut self, language: &str, text: &str) -> Option<u64> {
        #[cfg(feature = "mermaid")]
        if crate::mermaid::is_fence_language(language) && crate::mermaid::is_supported_diagram(text)
        {
            let id = AssetStore::mermaid_id(text, self.palette.dark);
            self.slot_assets.insert(id);
            if let Some(asset) = self.assets.get(id)
                && asset.status != AssetStatus::Failed
            {
                return Some(id);
            }
        }
        let _ = (language, text);
        None
    }

    fn asset_block(&mut self, id: u64, x: f32, width: f32) {
        self.slot_assets.insert(id);
        let Some(asset) = self.assets.get(id) else {
            return;
        };
        let margin = self.palette.code_margin;
        let content_width = (width - margin.horizontal()).max(1.0);
        let Some((box_width, box_height, _)) = fit_asset(asset.size, asset.size.1, content_width)
        else {
            return;
        };
        self.begin_block(margin.top);
        self.ops.push(DrawOp::Asset {
            id,
            rect: Rect {
                x: x + margin.left,
                y: self.y,
                width: box_width,
                height: box_height,
            },
            image: asset.image.clone(),
            math: asset.math.clone(),
        });
        self.y += box_height;
        self.end_block(margin.bottom.max(self.palette.paragraph_spacing));
    }

    fn code_block(&mut self, language: &str, text: &str, x: f32, width: f32) {
        let mut base = self.paragraph_style();
        base.family = Family::Named(self.palette.code_font_family.clone());
        base.size = self.palette.base_size;
        base.color = self.palette.code_text;
        base.ligatures = true;

        let mut flat = FlatText::default();
        let tokens = highlight::highlight(language, text, self.palette.dark);
        match tokens {
            Some(tokens) => {
                // Reserve once for the UTF-16 output and the maximum number of token spans.
                flat.text.reserve(text.encode_utf16().count());
                flat.spans.reserve(tokens.len().saturating_add(1));
                let mut cursor = 0usize;
                for token in tokens {
                    let start = (token.start as usize).min(text.len());
                    let end = (start + token.length as usize).min(text.len());
                    if start > cursor
                        && let Some(piece) = text.get(cursor..start)
                    {
                        flat.push(piece, &base);
                    }
                    if let Some(piece) = text.get(start..end) {
                        let mut style = base.clone();
                        if let Some(color) = token.color {
                            style.color = Rgba::from_argb(color);
                        }
                        if token.font_style.contains(FontStyle::BOLD) {
                            style.weight = 700;
                        }
                        if token.font_style.contains(FontStyle::ITALIC) {
                            style.italic = true;
                        }
                        if token.font_style.contains(FontStyle::UNDERLINE) {
                            style.decoration = style.decoration.union(Decoration::UNDERLINE);
                        }
                        if token.font_style.contains(FontStyle::STRIKETHROUGH) {
                            style.decoration = style.decoration.union(Decoration::STRIKETHROUGH);
                        }
                        flat.push(piece, &style);
                    }
                    cursor = cursor.max(end);
                }
                if cursor < text.len()
                    && let Some(piece) = text.get(cursor..)
                {
                    flat.push(piece, &base);
                }
            }
            None => flat.push(text, &base),
        }
        if flat.text.is_empty() {
            return;
        }

        let margin = self.palette.code_margin;
        let padding = self.palette.code_padding;
        self.begin_block(margin.top);
        let x = x + margin.left;
        let width = (width - margin.horizontal()).max(1.0);

        // One DirectWrite layout for a thousand-line code block makes every scroll frame
        // walk every syntax span in `draw_dwrite_text`. Chunking at line boundaries keeps
        // the off-screen ranges out of both the arrange and the paint pass; the chunks
        // concatenate back to the exact source for hit testing and copy.
        const LINES_PER_CHUNK: usize = 64;
        let mut boundaries = vec![0usize];
        let mut line = 0usize;
        for (index, unit) in flat.text.iter().enumerate() {
            if *unit == u16::from(b'\n') {
                line += 1;
                if line.is_multiple_of(LINES_PER_CHUNK) {
                    let next = index + 1;
                    if next < flat.text.len() {
                        boundaries.push(next);
                    }
                }
            }
        }
        if boundaries.last().copied() != Some(flat.text.len()) {
            boundaries.push(flat.text.len());
        }

        // The default buffer line height is 1.618 times the base font size.
        let line_height = self.palette.base_size * 1.618;
        let mut chunks = Vec::with_capacity(boundaries.len().saturating_sub(1));
        for pair in boundaries.windows(2) {
            let chunk = flat.slice(pair[0], pair[1]);
            if chunk.text.is_empty() {
                continue;
            }
            let layout = self.build_layout(
                &chunk,
                &base,
                (width - padding.horizontal()).max(1.0),
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                line_height,
            );
            let chunk_height = layout.height();
            chunks.push((layout, chunk.text, chunk_height));
        }
        // A chunk that ends with its boundary newline reports one extra empty line.
        // Overlap that line with the next chunk's first line; the glyphs are unaffected
        // and the block keeps the same height as the original single layout.
        let last_chunk = chunks.len().saturating_sub(1);
        let text_height = chunks
            .iter()
            .enumerate()
            .map(|(index, (_, _, chunk_height))| {
                if index == last_chunk {
                    *chunk_height
                } else {
                    (*chunk_height - line_height).max(0.0)
                }
            })
            .sum::<f32>();
        let height = text_height + padding.vertical();
        let rect = Rect {
            x,
            y: self.y,
            width,
            height,
        };
        self.ops.push(DrawOp::Fill {
            rect,
            color: self.palette.code_background,
            radius: self.palette.code_radius,
        });
        let border = self.palette.code_border_thickness;
        let border_width = border
            .left
            .max(border.top)
            .max(border.right)
            .max(border.bottom)
            .max(0.0);
        if border_width > 0.0 {
            self.ops.push(DrawOp::Stroke {
                rect,
                color: self.palette.code_border,
                width: border_width,
                radius: self.palette.code_radius,
                crisp: false,
            });
        }
        let mut text_y = self.y + padding.top;
        for (index, (layout, text, chunk_height)) in chunks.into_iter().enumerate() {
            self.emit_text(layout, x + padding.left, text_y, text);
            let advance = if index == last_chunk {
                chunk_height
            } else {
                (chunk_height - line_height).max(0.0)
            };
            text_y += advance;
        }
        self.y += height;
        self.end_block(margin.bottom.max(self.palette.paragraph_spacing));
    }

    fn quote(
        &mut self,
        kind: Option<AdmonitionKind>,
        blocks: &[Block],
        x: f32,
        width: f32,
        base: &SpanStyle,
    ) {
        let margin = self.palette.quote_margin;
        let admonition = kind.is_some();
        let padding = if admonition {
            self.palette.admonition_padding
        } else {
            self.palette.quote_padding
        };
        let bar = if admonition {
            0.0
        } else {
            self.palette.quote_border_thickness.left.max(0.0)
        };
        let radius = if admonition {
            self.palette.admonition_radius
        } else {
            self.palette.quote_radius
        };
        let bar_margin = self.palette.quote_bar_margin;
        let accent = kind
            .map(|kind| self.palette.admonition_color(kind))
            .unwrap_or(self.palette.quote_bar);
        let start_op = self.ops.len();
        self.begin_block(margin.top);
        let start_y = self.y;
        let x = x + margin.left;
        let width = (width - margin.horizontal()).max(1.0);
        self.y = start_y + padding.top;
        let content_x = x + bar + padding.left;
        let content_width = (width - bar - padding.horizontal()).max(1.0);
        if let Some(kind) = kind {
            self.quote_header(kind, content_x, content_width, base);
        }
        let mut quote_style = base.clone();
        quote_style.color = if admonition {
            self.palette.text
        } else {
            self.palette.quote_text
        };
        self.blocks(blocks, content_x, content_width, &quote_style);
        // A boxed admonition uses its padding as the only inset: the last child's
        // bottom margin would otherwise be added on top of it and make the box
        // bottom-heavy. Plain quotes keep the CSS-like behaviour where bottom
        // padding holds the trailing margin inside the border.
        if padding.bottom > 0.0 {
            if !admonition {
                self.y += self.pending_bottom;
            }
            self.pending_bottom = 0.0;
        }
        let end_y = self.y + padding.bottom;
        let rect = Rect {
            x,
            y: start_y,
            width,
            height: (end_y - start_y).max(1.0),
        };
        let background = kind
            .map(|kind| self.palette.admonition_background(kind))
            .unwrap_or(self.palette.quote_background);
        self.ops.insert(
            start_op,
            DrawOp::Fill {
                rect,
                color: background,
                radius,
            },
        );
        if admonition {
            self.ops.insert(
                start_op + 1,
                DrawOp::Stroke {
                    rect,
                    color: self.palette.table_border,
                    width: 1.0,
                    radius,
                    crisp: false,
                },
            );
        } else if bar > 0.0 {
            let bar_y = start_y + bar_margin.top;
            let bar_height = (rect.height - bar_margin.top - bar_margin.bottom).max(0.0);
            // A hairline reads better as a capsule than as a square-ended rule.
            let bar_radius = (bar * 0.5).min(bar_height * 0.5);
            self.ops.insert(
                start_op + 1,
                DrawOp::Fill {
                    rect: Rect {
                        x: x + bar_margin.left,
                        y: bar_y,
                        width: bar,
                        height: bar_height,
                    },
                    color: accent,
                    radius: bar_radius,
                },
            );
        }
        self.y = end_y;
        self.end_block(margin.bottom.max(self.palette.paragraph_spacing));
    }

    fn quote_header(&mut self, kind: AdmonitionKind, x: f32, width: f32, base: &SpanStyle) {
        let accent = self.palette.admonition_color(kind);
        let label = match kind {
            AdmonitionKind::Note => "Note",
            AdmonitionKind::Tip => "Tip",
            AdmonitionKind::Important => "Important",
            AdmonitionKind::Warning => "Warning",
            AdmonitionKind::Caution => "Caution",
        };
        let icon_size = (self.palette.base_size * 1.0).max(14.0);
        let gap = 6.0;

        let mut label_style = base.clone();
        label_style.family = Family::Named(self.palette.font_family.clone());
        label_style.size = self.palette.base_size;
        label_style.weight = 600;
        // InfoBar titles use the primary text colour; severity lives in the icon and
        // tinted background.
        label_style.color = self.palette.text;
        let mut label_flat = FlatText::default();
        label_flat.push(label, &label_style);
        let label_layout = self.build_layout(
            &label_flat,
            &label_style,
            (width - icon_size - gap).max(1.0),
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            0.0,
        );
        let (icon_layout, icon_text) = self.admonition_icon(kind, icon_size, accent);
        let label_height = label_layout.height();
        let header_height = label_height.max(icon_layout.height());
        let icon_y = self.y + (header_height - icon_layout.height()) * 0.5;
        self.emit_decorative_text(icon_layout, x, icon_y, icon_text);
        self.emit_decorative_text(
            label_layout,
            x + icon_size + gap,
            self.y + (header_height - label_height) * 0.5,
            label_flat.text,
        );
        self.y += header_height + 4.0;
    }

    /// Lays out one Segoe MDL2 Assets glyph, centred in `width`.
    fn glyph_layout(
        &mut self,
        glyph: char,
        size: f32,
        color: Rgba,
        width: f32,
    ) -> (TextLayout, Vec<u16>) {
        let style = SpanStyle {
            family: Family::Named(HSTRING::clone(windows_core::h!("Segoe MDL2 Assets"))),
            size,
            weight: 400,
            italic: false,
            color,
            background: None,
            highlight: None,
            highlight_text: None,
            decoration: Decoration::default(),
            link: None,
            script: None,
            ligatures: false,
        };

        let mut flat = FlatText::default();
        let mut buffer = [0u8; 4];
        flat.push(glyph.encode_utf8(&mut buffer), &style);
        let layout = self.build_layout(
            &flat,
            &style,
            width,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            0.0,
        );
        (layout, flat.text)
    }

    fn admonition_icon(
        &mut self,
        kind: AdmonitionKind,
        size: f32,
        color: Rgba,
    ) -> (TextLayout, Vec<u16>) {
        let glyph = match kind {
            AdmonitionKind::Note => '\u{e946}',      // Info
            AdmonitionKind::Tip => '\u{e82f}',       // Lightbulb
            AdmonitionKind::Important => '\u{e7c1}', // Flag
            AdmonitionKind::Warning => '\u{e7ba}',   // Warning triangle
            AdmonitionKind::Caution => '\u{e711}',   // Cancel
        };
        self.glyph_layout(glyph, size, color, size)
    }

    /// Draws the task marker like a WinUI `CheckBox`: a rounded neutral box, or an
    /// accent-filled box with a rounded check mark.
    fn task_checkbox(&mut self, x: f32, text_top: f32, checked: bool, font_size: f32) {
        const BOX: f32 = 16.0;
        const SLOT: f32 = 20.0;
        let line_height = if self.palette.paragraph_line_height > 0.0 {
            self.palette.paragraph_line_height
        } else {
            font_size * 1.35
        };
        let y = text_top + ((line_height - BOX) * 0.5).max(0.0);
        // Center the 16 DIP box in the 20 DIP slot reserved for the checkbox.
        let x = x + (SLOT - BOX) * 0.5;
        let rect = Rect {
            x,
            y,
            width: BOX,
            height: BOX,
        };
        self.ops.push(DrawOp::Fill {
            rect,
            color: if checked {
                self.palette.checkbox_checked_background
            } else {
                self.palette.checkbox_background
            },
            radius: self.palette.checkbox_radius,
        });
        if checked {
            let color = self.palette.checkbox_checked_foreground;
            const CHECK_WIDTH: f32 = 1.8;
            let points = [(x + 4.2, y + 8.1), (x + 6.8, y + 10.8), (x + 11.8, y + 5.2)];
            self.ops.push(DrawOp::Line {
                from: points[0],
                to: points[1],
                color,
                width: CHECK_WIDTH,
            });
            self.ops.push(DrawOp::Line {
                from: points[1],
                to: points[2],
                color,
                width: CHECK_WIDTH,
            });
            // Lines are butt-capped; small discs round the ends and the joint so the
            // mark reads like the WinUI check instead of a sharp polyline.
            let radius = CHECK_WIDTH * 0.5;
            for (px, py) in points {
                self.ops.push(DrawOp::Fill {
                    rect: Rect {
                        x: px - radius,
                        y: py - radius,
                        width: CHECK_WIDTH,
                        height: CHECK_WIDTH,
                    },
                    color,
                    radius,
                });
            }
        } else {
            self.ops.push(DrawOp::Stroke {
                rect,
                color: self.palette.checkbox_border,
                width: 1.0,
                radius: self.palette.checkbox_radius,
                crisp: false,
            });
        }
    }

    fn block_top_margin(&self, block: &Block) -> f32 {
        match block {
            Block::Paragraph { tight, .. } => {
                if *tight {
                    0.0
                } else {
                    self.palette.paragraph_margin.top
                }
            }
            Block::Heading { level, .. } => {
                let index = (*level as usize).clamp(1, 6) - 1;
                self.palette.heading_margins[index].top
            }
            Block::Code { .. } => self.palette.code_margin.top,
            Block::Quote { .. } => self.palette.quote_margin.top,
            Block::Table { .. } => self.palette.table_margin.top,
            Block::Rule => self.palette.rule_margin.top,
            Block::List { .. } | Block::Anchor { .. } => 0.0,
        }
    }

    fn list(
        &mut self,
        ordered: bool,
        start: u64,
        items: &[ListItem],
        x: f32,
        width: f32,
        base: &SpanStyle,
    ) {
        // Each level indents by 10 DIP, and the bullet's natural width plus a 4 DIP gap
        // decides where the item text starts. The public properties adjust those defaults.
        let indent = (10.0 + (self.palette.gutter_width - 3.0)).max(0.0);
        let gap = (4.0 + (self.palette.bullet_spacing - 3.0)).max(0.0);
        self.list_depth += 1;
        self.begin_block(0.0);
        // Right-align ordered markers in the widest marker's width.
        let mut markers = Vec::with_capacity(items.len());
        let mut marker_width: f32 = 0.0;
        for (index, item) in items.iter().enumerate() {
            if item.task.is_some() {
                markers.push(None);
                continue;
            }
            let bullet = if ordered {
                format!("{}.", start + index as u64)
            } else {
                "\u{2022}".to_string()
            };
            let mut bullet_style = base.clone();
            bullet_style.color = self.palette.text;
            let mut bullet_flat = FlatText::default();
            bullet_flat.push(&bullet, &bullet_style);
            let bullet_layout = self.build_layout(
                &bullet_flat,
                &bullet_style,
                f32::INFINITY,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                0.0,
            );
            marker_width = marker_width.max(bullet_layout.width());
            markers.push(Some((bullet_layout, bullet_flat.text)));
        }
        let has_task = items.iter().any(|item| item.task.is_some());
        // Task lists reserve a 20 DIP checkbox slot; keep bullets aligned with it in a
        // mixed task list, and otherwise align everything in the widest marker's gutter.
        let gutter = marker_width.max(if has_task { 20.0 } else { 0.0 });
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.begin_block(4.0);
            }
            let item_start = self.y;
            let bullet_y = item_start
                + item
                    .blocks
                    .first()
                    .map(|block| self.block_top_margin(block))
                    .unwrap_or(0.0);
            let mut deferred_bullet = None;
            let text_x;
            if let Some(done) = item.task {
                self.task_checkbox(x + indent, bullet_y, done, base.size);
                text_x = x + indent + gutter + gap;
            } else {
                let Some((bullet_layout, bullet_text)) = markers[index].take() else {
                    continue;
                };
                let bullet_width = bullet_layout.width();
                let bullet_x = x + indent + (gutter - bullet_width).max(0.0);
                deferred_bullet = Some((bullet_layout, bullet_x, bullet_text));
                text_x = x + indent + gutter + gap;
            }
            let ops_start = self.ops.len();
            self.blocks(&item.blocks, text_x, (width - (text_x - x)).max(1.0), base);
            // A tall inline image expands the first line box. Align the bullet to the
            // baseline of that line instead of the layout top so it stays next to the
            // first line of text rather than floating above it.
            let first_baseline = self.ops[ops_start..].iter().find_map(|op| match op {
                DrawOp::Text { layout, y, .. } => {
                    layout.first_baseline().map(|baseline| *y + baseline)
                }
                _ => None,
            });
            if let Some((bullet_layout, bullet_x, bullet_text)) = deferred_bullet {
                let bullet_baseline = bullet_layout.first_baseline();
                let y = match (first_baseline, bullet_baseline) {
                    (Some(first), Some(bullet)) => first - bullet,
                    _ => bullet_y,
                };
                self.emit_decorative_text(bullet_layout, bullet_x, y, bullet_text);
            }
            if self.y <= item_start {
                self.y = item_start + self.palette.base_size * 1.6;
            }
        }
        let top_level = self.list_depth == 1;
        self.list_depth -= 1;
        if top_level {
            self.end_block(self.palette.list_spacing);
        }
    }

    fn table(&mut self, table: TableSpec<'_>, align: Align, x: f32, width: f32, base: &SpanStyle) {
        let TableSpec {
            alignments,
            header_rows,
            rows,
            widths,
        } = table;
        let columns = rows
            .iter()
            .map(Vec::len)
            .chain(std::iter::once(alignments.len()))
            .max()
            .unwrap_or(0);
        if columns == 0 || rows.is_empty() {
            return;
        }
        let border = self.palette.table_border_thickness.max(0.0);
        let padding = self.palette.table_cell_padding;
        let margin = self.palette.table_margin;
        self.begin_block(margin.top);
        let mut x = x + margin.left;
        let width = (width - margin.horizontal()).max(1.0);
        let available = (width - border * (columns as f32 + 1.0)).max(1.0);
        let min_width = padding.horizontal() + 24.0;

        let mut natural = vec![0.0f32; columns];
        for (row_index, row) in rows.iter().enumerate() {
            for (column, natural_width) in natural.iter_mut().enumerate() {
                let content = row.get(column).map(Vec::as_slice).unwrap_or(&[]);
                let mut style = base.clone();
                if row_index < header_rows {
                    style.weight = 600;
                }
                let mut flat = FlatText::default();
                self.flatten_table_cell(content, &style, f32::INFINITY, &mut flat);
                if wide_is_blank(&flat.text) && flat.boxes.is_empty() {
                    continue;
                }
                let layout = self.build_layout(
                    &flat,
                    &style,
                    f32::INFINITY,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    0.0,
                );
                *natural_width = natural_width.max(layout.width() + padding.horizontal());
            }
        }
        for (column, hint) in widths.iter().enumerate() {
            if let Some(fraction) = hint
                && column < natural.len()
            {
                natural[column] = available * fraction.clamp(0.0, 1.0);
            }
        }
        let border_width = border * (columns as f32 + 1.0);
        let natural_width = natural
            .iter()
            .map(|column| column.max(min_width))
            .sum::<f32>()
            + border_width;
        let (widths, table_width) =
            if align != Align::Left && widths.iter().all(Option::is_none) && natural_width <= width
            {
                // An aligned table keeps its natural width and is offset inside the line;
                // left-aligned tables keep the old fill-the-row behaviour.
                let widths: Vec<f32> = natural.iter().map(|column| column.max(min_width)).collect();
                let table_width = widths.iter().sum::<f32>() + border_width;
                x += match align {
                    Align::Center => (width - table_width) * 0.5,
                    Align::Right => width - table_width,
                    Align::Left => 0.0,
                }
                .max(0.0);
                (widths, table_width)
            } else {
                let widths = allocate_columns(&natural, available, min_width);
                let table_width = widths.iter().sum::<f32>() + border_width;
                (widths, table_width)
            };

        let start_y = self.y;
        for (row_index, row) in rows.iter().enumerate() {
            let mut cell_layouts = Vec::with_capacity(columns);
            let mut row_height: f32 = 0.0;
            for (column, cell_width) in widths.iter().enumerate() {
                let content = row.get(column).map(Vec::as_slice).unwrap_or(&[]);
                let mut style = base.clone();
                if row_index < header_rows {
                    style.weight = 600;
                }
                let content_width = (cell_width - padding.horizontal()).max(1.0);
                let mut flat = FlatText::default();
                self.flatten_table_cell(content, &style, content_width, &mut flat);
                if wide_is_blank(&flat.text) && flat.boxes.is_empty() {
                    cell_layouts.push(None);
                    continue;
                }
                let align = alignments.get(column).copied().unwrap_or_default();
                let layout = self.build_layout(
                    &flat,
                    &style,
                    content_width,
                    match align {
                        Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                        Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                        Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
                    },
                    true,
                    // Match paragraph leading; DirectWrite's font-metric default is
                    // noticeably tighter and made wrapped cells look cramped next to the
                    // body text.
                    self.palette.paragraph_line_height,
                );
                row_height = row_height.max(layout.height());
                cell_layouts.push(Some((layout, flat.text)));
            }
            let row_height = row_height + padding.vertical();
            // Centre cell content vertically, like browser tables.
            let content_height = (row_height - padding.vertical()).max(0.0);
            if row_index < header_rows {
                self.ops.push(DrawOp::Fill {
                    rect: Rect {
                        x,
                        y: self.y,
                        width: table_width,
                        height: row_height,
                    },
                    color: self.palette.table_header_background,
                    radius: 0.0,
                });
            }
            let mut column_x = x + border;
            for (column, cell) in cell_layouts.into_iter().enumerate() {
                if let Some((layout, text)) = cell {
                    let centered = ((content_height - layout.height()) * 0.5).max(0.0);
                    self.emit_text(
                        layout,
                        column_x + padding.left,
                        self.y + padding.top + centered,
                        text,
                    );
                }
                column_x += widths[column] + border;
            }
            self.y += row_height;
            self.ops.push(DrawOp::Line {
                from: (x, self.y),
                to: (x + table_width, self.y),
                color: self.palette.table_border,
                width: border,
            });
        }

        let end_y = self.y;
        // Centre each vertical edge in its border strip; the left edge otherwise doubles up.
        let mut column_x = x + border;
        for width in &widths {
            self.ops.push(DrawOp::Line {
                from: (column_x - border * 0.5, start_y),
                to: (column_x - border * 0.5, end_y),
                color: self.palette.table_border,
                width: border,
            });
            column_x += width + border;
        }
        self.ops.push(DrawOp::Line {
            from: (x + table_width - border * 0.5, start_y),
            to: (x + table_width - border * 0.5, end_y),
            color: self.palette.table_border,
            width: border,
        });
        // Square corners; the last row already draws the bottom edge.
        self.ops.push(DrawOp::Line {
            from: (x, start_y),
            to: (x + table_width, start_y),
            color: self.palette.table_border,
            width: border,
        });
        self.end_block(margin.bottom.max(self.palette.paragraph_spacing));
    }

    fn emit_text(&mut self, layout: TextLayout, x: f32, y: f32, text: Vec<u16>) {
        self.emit_text_selectable(layout, x, y, text, true);
    }

    fn emit_decorative_text(&mut self, layout: TextLayout, x: f32, y: f32, text: Vec<u16>) {
        self.emit_text_selectable(layout, x, y, text, false);
    }

    fn emit_text_selectable(
        &mut self,
        layout: TextLayout,
        x: f32,
        y: f32,
        text: Vec<u16>,
        selectable: bool,
    ) {
        match layout {
            TextLayout::DWrite(layout) => self.emit_text_dwrite(layout, x, y, text, selectable),
            TextLayout::Empty => {}
        }
    }

    fn emit_text_dwrite(
        &mut self,
        layout: Rc<dwrite_text::Text>,
        x: f32,
        y: f32,
        text: Vec<u16>,
        selectable: bool,
    ) {
        let mut decorations = Vec::new();
        let mut links = Vec::new();
        for range in &layout.ranges {
            if range.background.is_none() && range.highlight.is_none() && range.link.is_none() {
                continue;
            }
            let metrics = layout.hit_test_range(range.start_utf16, range.len_utf16);
            for (metric_index, metric) in metrics.iter().enumerate() {
                let rect = Rect {
                    x: x + metric.left,
                    y: y + metric.top,
                    width: metric.width,
                    height: metric.height,
                };
                let mut link_rect = rect;
                if let Some(highlight) = range.highlight {
                    // `==mark==` / `<mark>`: background only, no code-chip padding or
                    // border. Each wrapped line gets its own rectangle.
                    decorations.push(DrawOp::Fill {
                        rect,
                        color: highlight,
                        radius: 2.0,
                    });
                }
                if let Some(background) = range.background {
                    // The horizontal padding is reserved by the pad objects around the
                    // code, so it is only drawn at the true start and end of a span that
                    // may wrap over several lines.
                    let pad_left = if metric_index == 0 {
                        INLINE_CODE_PADDING_X
                    } else {
                        0.0
                    };
                    let pad_right = if metric_index + 1 == metrics.len() {
                        INLINE_CODE_PADDING_X
                    } else {
                        0.0
                    };
                    // The line box is taller than a smaller inline-code font and puts
                    // its extra leading above the glyphs. Build the chip from the code
                    // span's own ascent/descent around the shared baseline instead, so
                    // the space above and below the text is symmetric.
                    let baseline = layout
                        .line_baseline_at(metric.top)
                        .unwrap_or(metric.top + metric.height * 0.8);
                    let glyph_top = baseline - range.size * 0.90;
                    let glyph_bottom = baseline + range.size * 0.25;
                    let top = glyph_top - INLINE_CODE_PADDING_Y;
                    let bottom = glyph_bottom + INLINE_CODE_PADDING_Y;
                    let (top, bottom) = if bottom > top {
                        (top, bottom)
                    } else {
                        (
                            metric.top + metric.height * 0.1,
                            metric.top + metric.height * 0.9,
                        )
                    };
                    let chip = Rect {
                        x: rect.x - pad_left,
                        y: y + top,
                        width: rect.width + pad_left + pad_right,
                        height: (bottom - top).max(1.0),
                    };
                    // The padded chip is clickable, including code inside a link.
                    link_rect = chip;
                    decorations.push(DrawOp::Fill {
                        rect: chip,
                        color: background,
                        radius: INLINE_CODE_RADIUS,
                    });
                    // XAML draws the border inside the padded box; inset by half the
                    // stroke width so the 1 DIP line stays within the chip.
                    let inset = INLINE_CODE_BORDER * 0.5;
                    decorations.push(DrawOp::Stroke {
                        rect: Rect {
                            x: chip.x + inset,
                            y: chip.y + inset,
                            width: (chip.width - inset * 2.0).max(0.0),
                            height: (chip.height - inset * 2.0).max(0.0),
                        },
                        color: self.palette.inline_code_border,
                        width: INLINE_CODE_BORDER,
                        radius: (INLINE_CODE_RADIUS - inset).max(0.0),
                        crisp: false,
                    });
                }
                if let Some(link) = &range.link {
                    links.push(LinkRegion {
                        url: Arc::clone(link),
                        source: Arc::clone(link),
                        rect: link_rect,
                    });
                }
            }
        }
        let mut assets = Vec::new();
        for asset in &layout.assets {
            let Some(source) = self.assets.get(asset.id) else {
                continue;
            };
            for metric in layout.hit_test_range(asset.start_utf16, 1) {
                // The range metric is the whole line box. Draw the object's own box
                // instead: it is baseline-aligned inside that line and must not stretch
                // when the line is taller because of adjacent text or line spacing.
                let baseline = layout
                    .line_baseline_at(metric.top)
                    .unwrap_or(metric.top + asset.baseline);
                let rect = Rect {
                    x: x + metric.left,
                    y: y + (baseline - asset.baseline).max(metric.top),
                    width: asset.width,
                    height: asset.height,
                };
                if let Some(url) = &asset.link {
                    links.push(LinkRegion {
                        url: Arc::clone(url),
                        source: Arc::clone(url),
                        rect,
                    });
                }
                assets.push(DrawOp::Asset {
                    id: asset.id,
                    rect,
                    image: source.image.clone(),
                    math: source.math.clone(),
                });
            }
        }
        self.ops.append(&mut decorations);
        self.ops.append(&mut assets);
        self.links.extend(links);
        let local_text = self.text_in_slot;
        if selectable {
            self.text_in_slot += 1;
        }
        self.ops.push(DrawOp::Text {
            layout: TextLayout::DWrite(layout),
            x,
            y,
            text: Arc::new(text),
            slot: self.slot,
            local_text,
            selectable,
        });
    }

    fn flatten(
        &mut self,
        inlines: &[Inline],
        style: &SpanStyle,
        max_width: f32,
        out: &mut FlatText,
    ) {
        for inline in inlines {
            match inline {
                Inline::Text(text) => out.push_text(text, style),
                Inline::SoftBreak => out.push(" ", style),
                Inline::HardBreak => out.push("\n", style),
                Inline::Strong(content) => {
                    let mut style = style.clone();
                    style.weight = self.palette.bold_weight;
                    self.flatten(content, &style, max_width, out);
                }
                Inline::Emphasis(content) => {
                    let mut style = style.clone();
                    style.italic = true;
                    self.flatten(content, &style, max_width, out);
                }
                Inline::Strike(content) => {
                    let mut style = style.clone();
                    style.decoration = style.decoration.union(Decoration::STRIKETHROUGH);
                    self.flatten(content, &style, max_width, out);
                }
                Inline::Superscript(content) => {
                    let mut style = style.clone();
                    style.script = Some(dwrite_text::Script::Super);
                    self.flatten(content, &style, max_width, out);
                }
                Inline::Subscript(content) => {
                    let mut style = style.clone();
                    style.script = Some(dwrite_text::Script::Sub);
                    self.flatten(content, &style, max_width, out);
                }
                Inline::Mark(content) => {
                    let mut style = style.clone();
                    style.highlight = Some(self.palette.mark_background);
                    // The fill is translucent, so keep the normal text colour instead of
                    // the selection text colour (which assumes an opaque highlight).
                    style.highlight_text = Some(self.palette.text);
                    self.flatten(content, &style, max_width, out);
                }
                Inline::Code(text) => self.push_inline_code(text, style, out),
                Inline::Math { tex, display } => {
                    let font_size = crate::math::font_size(style.size, *display);
                    let id = AssetStore::math_id(tex, font_size, style.color, *display);
                    self.slot_assets.insert(id);
                    if let Some(asset) = self.assets.get(id)
                        && asset.status != AssetStatus::Failed
                        && let Some((width, height, baseline)) =
                            fit_asset(asset.size, asset.baseline, max_width)
                    {
                        out.push_asset(AssetBoxSpec {
                            id,
                            width,
                            height,
                            baseline,
                            margin_right: 0.0,
                            margin_bottom: 0.0,
                            link: style.link.clone(),
                            placeholder: true,
                            source: Some(Arc::from(tex.as_str())),
                        });
                        continue;
                    }
                    // A formula that could not be laid out keeps the old inline-code
                    // fallback rather than leaving a hole in the line.
                    self.push_inline_code(tex, style, out);
                }
                Inline::Link { url, content } => {
                    let mut style = style.clone();
                    style.color = self.palette.link;
                    style.decoration = style.decoration.union(Decoration::UNDERLINE);
                    style.link = Some(Arc::from(url.as_str()));
                    self.flatten(content, &style, max_width, out);
                }
                Inline::Image {
                    url,
                    title,
                    alt,
                    width,
                    height,
                    ..
                } => {
                    if remend_utf16::is_incomplete_image_placeholder(url) {
                        if !alt.is_empty() {
                            out.push(alt, style);
                        }
                        continue;
                    }
                    let target = AssetStore::image_target(url, *width, *height);
                    let id = AssetStore::image_id(url, self.base_url, target);
                    self.slot_assets.insert(id);
                    let width_cap = if self.palette.image_max_width > 0.0 {
                        max_width.min(self.palette.image_max_width)
                    } else {
                        max_width
                    };
                    let Some(asset) = self.assets.get(id) else {
                        continue;
                    };
                    // Leave the space empty until the first decode supplies a size. A
                    // reload after viewport eviction keeps its last size, so the document
                    // does not collapse while the image is fetched again.
                    if asset.status == AssetStatus::Loading
                        && (asset.size.0 <= 0.0 || asset.size.1 <= 0.0)
                    {
                        continue;
                    }
                    if asset.status != AssetStatus::Failed
                        && let Some((width, height)) = fit_image(
                            asset.size,
                            asset.image.as_ref().map(|image| {
                                let (width, height) = image.pixel_size();
                                (width as f32, height as f32)
                            }),
                            *width,
                            *height,
                            width_cap,
                            self.palette.image_max_height,
                        )
                    {
                        out.push_asset(AssetBoxSpec {
                            id,
                            width,
                            height,
                            baseline: height,
                            margin_right: IMAGE_RIGHT_GAP,
                            margin_bottom: if self.in_table_cell { 0.0 } else { IMAGE_GAP },
                            link: style.link.clone(),
                            placeholder: false,
                            source: None,
                        });
                        continue;
                    }
                    let label = if !alt.is_empty() {
                        alt.clone()
                    } else if !title.is_empty() {
                        title.clone()
                    } else {
                        url.clone()
                    };
                    let mut style = style.clone();
                    style.color = self.palette.link;
                    style.decoration = style.decoration.union(Decoration::UNDERLINE);
                    style.link = Some(Arc::from(url.as_str()));
                    out.push(&label, &style);
                }
            }
        }
    }

    fn push_inline_code(&self, text: &str, style: &SpanStyle, out: &mut FlatText) {
        if text.is_empty() {
            return;
        }
        let mut style = style.clone();
        style.family = Family::Mono;
        // Slightly smaller than the surrounding text, but still relative to it, so code
        // in a heading keeps the heading's scale.
        style.size = (style.size * 0.9).max(1.0);
        // Inline code takes the buffer font weight, so bold text does not make the
        // code span bold. Inside a link the link colour wins.
        style.weight = 400;
        style.color = if style.link.is_some() {
            self.palette.link
        } else {
            self.palette.inline_code_text
        };
        // The chip fill follows the active theme.
        style.background = Some(self.palette.inline_code_background);
        // Reserve the chip's horizontal padding in the line so it never overlaps the
        // neighbouring glyphs. The pads are invisible, zero-height inline objects.
        out.push_pad(INLINE_CODE_PADDING_X, dwrite_text::PadSide::Leading);
        out.push(text, &style);
        out.push_pad(INLINE_CODE_PADDING_X, dwrite_text::PadSide::Trailing);
    }
}

/// Distributes table width using each column's natural width.
fn allocate_columns(natural: &[f32], available: f32, minimum: f32) -> Vec<f32> {
    let count = natural.len();
    if count == 0 {
        return Vec::new();
    }
    let floor = minimum.max(1.0);
    if available <= floor * count as f32 {
        return vec![(available / count as f32).max(1.0); count];
    }
    let natural: Vec<f32> = natural.iter().map(|width| width.max(floor)).collect();
    let total: f32 = natural.iter().sum();
    if total <= available {
        // A narrow table stays at its natural width instead of stretching every column to
        // consume the document width.
        return natural;
    }

    let mut widths = vec![0.0f32; count];
    let mut assigned = vec![false; count];
    let mut remaining = available;
    let mut remaining_count = count;
    while remaining_count > 0 {
        let fair = remaining / remaining_count as f32;
        let mut progress = false;
        for (index, width) in natural.iter().enumerate() {
            if !assigned[index] && *width <= fair {
                widths[index] = *width;
                assigned[index] = true;
                remaining -= *width;
                remaining_count -= 1;
                progress = true;
            }
        }
        if !progress {
            for (index, width) in widths.iter_mut().enumerate() {
                if !assigned[index] {
                    *width = fair.max(1.0);
                }
            }
            break;
        }
    }
    widths
}

fn text_alignment(align: Align) -> DWRITE_TEXT_ALIGNMENT {
    match align {
        Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
        Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
        Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
    }
}

fn fit_asset(size: (f32, f32), baseline: f32, max_width: f32) -> Option<(f32, f32, f32)> {
    if size.0 <= 0.0 || size.1 <= 0.0 {
        return None;
    }
    let scale = (max_width / size.0).min(1.0);
    Some((size.0 * scale, size.1 * scale, baseline * scale))
}

/// Fits an image into the available box, preserving aspect ratio.
fn fit_image(
    size: (f32, f32),
    pixels: Option<(f32, f32)>,
    width: Option<f32>,
    height: Option<f32>,
    max_width: f32,
    max_height: f32,
) -> Option<(f32, f32)> {
    if size.0 <= 0.0 || size.1 <= 0.0 {
        return None;
    }
    let ratio = pixels.filter(|(w, h)| *w > 0.0 && *h > 0.0).unwrap_or(size);
    let (width, height) = match (width, height) {
        (Some(width), Some(height)) => (width, height),
        (Some(width), None) => (width, width * ratio.1 / ratio.0),
        (None, Some(height)) => (height * ratio.0 / ratio.1, height),
        (None, None) => (size.0, size.1),
    };
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let mut scale = (max_width / width).min(1.0);
    if max_height.is_finite() && max_height > 0.0 {
        scale = scale.min(max_height / height);
    }
    Some((width * scale, height * scale))
}

pub(crate) fn union(a: Rect, b: Rect) -> Rect {
    if a.width <= 0.0 || a.height <= 0.0 {
        return b;
    }
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = a.right().max(b.right());
    let bottom = a.bottom().max(b.bottom());
    Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    }
}

fn build_layout(
    ts: &mut TextSystem,
    flat: &FlatText,
    base: &SpanStyle,
    options: BuildOptions<'_>,
) -> TextLayout {
    let BuildOptions {
        max_width,
        alignment,
        palette,
        break_words,
        line_height,
    } = options;
    if let Some(system) = ts.dwrite.as_ref() {
        let family = match &base.family {
            Family::Named(name) => name,
            Family::Mono => &palette.code_font_family,
        };
        let spans: Vec<dwrite_text::Span> = flat
            .spans
            .iter()
            .map(|(range, style)| dwrite_text::Span {
                start: range.start,
                end: range.end,
                family: match &style.family {
                    Family::Named(name) => name.clone(),
                    Family::Mono => palette.code_font_family.clone(),
                },
                size: style.size,
                weight: style.weight,
                italic: style.italic,
                color: style.highlight_text.unwrap_or(style.color),
                background: style.background,
                highlight: style.highlight,
                link: style.link.clone(),
                underline: style.decoration.contains(Decoration::UNDERLINE),
                strike: style.decoration.contains(Decoration::STRIKETHROUGH),
                script: style.script,
                ligatures: style.ligatures,
            })
            .collect();
        // A trailing pad must stay before anything else at the same offset (a following
        // image), while a leading pad follows an image that ends at the code's start.
        let mut boxes: Vec<(usize, u8, dwrite_text::BoxSpec)> = flat
            .boxes
            .iter()
            .map(|asset| {
                (
                    asset.index,
                    1,
                    dwrite_text::BoxSpec {
                        id: asset.id,
                        index: asset.index,
                        width: asset.width,
                        height: asset.height,
                        baseline: asset.baseline,
                        margin_right: asset.margin_right,
                        margin_bottom: asset.margin_bottom,
                        link: asset.link.clone(),
                        pad: None,
                        placeholder: asset.placeholder,
                        source: asset.source.clone(),
                    },
                )
            })
            .chain(flat.pads.iter().map(|(index, width, side)| {
                let rank = match side {
                    dwrite_text::PadSide::Trailing => 0,
                    dwrite_text::PadSide::Leading => 2,
                };
                (
                    *index,
                    rank,
                    dwrite_text::BoxSpec {
                        id: 0,
                        index: *index,
                        width: *width,
                        height: 0.0,
                        baseline: 0.0,
                        margin_right: 0.0,
                        margin_bottom: 0.0,
                        link: None,
                        pad: Some(*side),
                        placeholder: false,
                        source: None,
                    },
                )
            }))
            .collect();
        boxes.sort_by_key(|(index, rank, _)| (*index, *rank));
        let boxes: Vec<dwrite_text::BoxSpec> = boxes.into_iter().map(|(_, _, spec)| spec).collect();
        if let Ok(text) = dwrite_text::Text::new_wide(
            system,
            &flat.text,
            &dwrite_text::TextOptions {
                family,
                size: base.size,
                weight: base.weight,
                italic: base.italic,
                alignment,
                max_width,
                break_words,
                line_height,
            },
            &spans,
            &boxes,
        ) {
            return TextLayout::DWrite(Rc::new(text));
        }
    }
    TextLayout::Empty
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown_view::document::parse;

    fn palette() -> Palette {
        Palette::light()
    }

    /// Test-only UTF-8 view of a text op; production selection works in UTF-16.
    fn op_text(op: &DrawOp) -> String {
        match op {
            DrawOp::Text { text, .. } => String::from_utf16_lossy(text),
            _ => String::new(),
        }
    }

    #[test]
    fn lazy_layout_remembers_its_document_identity() {
        let document = Rc::new(parse("# Heading\n\nBody.\n"));
        let other = Rc::new(parse("# Other\n\nBody.\n"));
        let mut lazy = LazyLayout::estimate(document.as_ref(), 420.0, &palette());
        assert!(!lazy.belongs_to(document.as_ref()));
        lazy.attach_document(&document);
        assert!(lazy.belongs_to(document.as_ref()));
        assert!(!lazy.belongs_to(other.as_ref()));
    }

    #[test]
    fn links_with_the_same_url_keep_distinct_identity() {
        let document = parse("[one](https://example.com) and [two](https://example.com)\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let links: Vec<_> = layout
            .links
            .iter()
            .filter(|link| link.url.as_ref() == "https://example.com")
            .collect();
        assert_eq!(links.len(), 2);
        // Hovering one occurrence must not clear the other occurrence's underline.
        assert!(!Arc::ptr_eq(&links[0].source, &links[1].source));
    }

    #[test]
    fn spans_use_utf16_offsets_after_a_surrogate_pair() {
        let document = parse("a😀b [c](https://example.com)\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let text = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    layout: TextLayout::DWrite(text),
                    ..
                } => Some(text),
                _ => None,
            })
            .expect("paragraph layout");
        let range = text
            .ranges
            .iter()
            .find(|range| range.link.is_some())
            .expect("the link range");
        assert_eq!(
            (range.start_utf16, range.len_utf16),
            (5, 1),
            "the link starts after 1 + 2 + 1 + 1 UTF-16 units, not UTF-8 bytes"
        );
    }

    #[test]
    fn top_level_slots_cover_the_eager_draw_list() {
        let document = parse(
            "# Title\n\nA paragraph with [a link](https://example.com).\n\n\
             - first\n- second\n\n```rust\nfn main() {}\n```\n\n\
             | a | b |\n| - | - |\n| 1 | 2 |\n",
        );
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        assert_eq!(layout.slots.len(), document.blocks.len());
        assert_eq!(layout.slots.first().map(|slot| slot.op_start), Some(0));
        assert_eq!(
            layout.slots.last().map(|slot| slot.op_end),
            Some(layout.ops.len())
        );
        for (index, slot) in layout.slots.iter().enumerate() {
            assert_eq!(slot.block, index);
            assert!(slot.measured);
            assert!(slot.height.is_finite() && slot.height >= 0.0);
            if index > 0 {
                assert_eq!(layout.slots[index - 1].op_end, slot.op_start);
            }
        }
        let slot = layout
            .slots
            .iter()
            .find(|slot| slot.height > 0.0)
            .expect("a measured slot");
        assert_eq!(
            layout.slot_at_y(slot.top + slot.height * 0.5),
            Some(slot.block)
        );
    }

    #[test]
    fn empty_code_blocks_have_no_estimated_content_height() {
        let document = parse("```\n```\n");
        assert!(matches!(
            document.blocks.as_slice(),
            [Block::Code { text, .. }] if text.is_empty()
        ));

        let estimated = estimate_block_height(&document.blocks[0], 420.0, &palette());
        assert_eq!(estimated, 0.0);

        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &AssetStore::default(),
            "",
            &mut TextSystem::default(),
        );
        assert_eq!(layout.slots[0].height, 0.0);
    }

    #[test]
    fn estimated_slots_cover_every_block_in_order() {
        let document = parse(
            "# Title\n\nA paragraph with enough text to estimate.\n\n\
             - first\n- second\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n",
        );
        let slots = estimate_document_slots(&document, 420.0, &palette());
        assert_eq!(slots.len(), document.blocks.len());
        for (index, slot) in slots.iter().enumerate() {
            assert_eq!(slot.block, index);
            assert!(!slot.measured);
            assert!(slot.height.is_finite() && slot.height > 0.0);
            if index > 0 {
                assert!(slot.top >= slots[index - 1].top);
            }
        }
    }

    #[test]
    fn lazy_promotion_shifts_following_slots() {
        let document = parse("First paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n");
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        let old_height = lazy.slots[0].height;
        let next_top = lazy.slots[1].top;
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        assert!(lazy.promote(0, &document, &palette(), &assets, "", &mut ts));
        assert!(lazy.slots[0].measured);
        assert!(!lazy.slots[0].ops.is_empty());
        let delta = lazy.slots[0].height - old_height;
        assert!((lazy.slots[1].top - (next_top + delta)).abs() < 0.001);
    }

    #[test]
    fn nested_block_sequence_applies_first_non_anchor_top_margin() {
        let palette = palette();
        let paragraph = Block::Paragraph {
            content: vec![Inline::Text("first".to_string().into())],
            align: Align::Left,
            tight: false,
        };
        let with_anchor = [
            Block::Anchor {
                id: "target".to_string(),
            },
            paragraph.clone(),
        ];
        let without_anchor = [paragraph];

        assert_eq!(
            estimate_block_sequence(&with_anchor, 420.0, &palette),
            estimate_block_sequence(&without_anchor, 420.0, &palette)
        );
    }

    #[test]
    fn list_item_gap_ignores_trailing_anchors() {
        let palette = palette();
        let paragraph = Block::Paragraph {
            content: vec![Inline::Text("item".to_string().into())],
            align: Align::Left,
            tight: false,
        };
        let item = ListItem {
            task: None,
            blocks: vec![
                paragraph.clone(),
                Block::Anchor {
                    id: "target".to_string(),
                },
            ],
        };
        assert_eq!(
            estimate_list_item_gap(&item, &palette),
            block_bottom_margin(&paragraph, &palette).max(4.0)
        );
    }

    #[test]
    fn quote_estimate_includes_trailing_margin_only_with_bottom_padding() {
        let mut palette = palette();
        palette.quote_padding.bottom = 0.0;
        let quote = parse("> quoted text\n");
        let Block::Quote { blocks, .. } = &quote.blocks[0] else {
            panic!("expected a quote");
        };
        let inner_width = (420.0
            - palette.quote_border_thickness.left.max(0.0)
            - palette.quote_padding.horizontal())
        .max(1.0);
        let child_height = estimate_block_sequence(blocks, inner_width, &palette);
        let quote_height = estimate_block_height(&quote.blocks[0], 420.0, &palette);
        let expected_without_bottom_padding = child_height + palette.quote_padding.vertical();
        assert!(
            (quote_height - expected_without_bottom_padding).abs() < 0.01,
            "quote without bottom padding must leave the child's trailing margin outside"
        );

        let mut padded = palette.clone();
        padded.quote_padding.bottom = 8.0;
        let padded_height = estimate_block_height(&quote.blocks[0], 420.0, &padded);
        let expected_with_bottom_padding = estimate_block_sequence(blocks, inner_width, &padded)
            + trailing_block_bottom_margin(blocks, &padded)
            + padded.quote_padding.vertical();
        assert!(
            (padded_height - expected_with_bottom_padding).abs() < 0.01,
            "quote with bottom padding must include the child's trailing margin"
        );
    }

    #[test]
    fn promoting_every_slot_matches_eager_content_heights() {
        let document = parse(
            "# Title\n\nA paragraph.\n\n\
             - first\n\n- second\n\n```rust\nfn main() {}\n```\n\n\
             > quoted text\n\n---\n\n\
             | a | b |\n| - | - |\n| 1 | 2 |\n",
        );
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let eager = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        for index in 0..lazy.slots.len() {
            assert!(lazy.promote(index, &document, &palette(), &assets, "", &mut ts));
        }
        assert_eq!(lazy.slots.len(), eager.slots.len());
        for (lazy, eager) in lazy.slots.iter().zip(&eager.slots) {
            assert!(
                (lazy.height - eager.height).abs() < 1.0,
                "block {} height: {} vs {}",
                lazy.block,
                lazy.height,
                eager.height
            );
            assert!(
                (lazy.top - eager.top).abs() < 1.0,
                "block {} top: {} vs {}",
                lazy.block,
                lazy.top,
                eager.top
            );
        }
        assert!((lazy.height - eager.height).abs() < 1.0);
        assert!(lazy.height.is_finite() && lazy.height > 0.0);
    }

    #[test]
    fn a_width_reflow_invalidates_measured_slots() {
        let document = parse("# Title\n\nFirst paragraph.\n\nSecond paragraph.\n");
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        assert!(lazy.promote(0, &document, &palette(), &assets, "", &mut ts));
        assert!(lazy.slots[0].measured);
        lazy.reflow_width(&document, 500.0, &palette());
        assert!((lazy.width - 500.0).abs() < 0.001);
        assert!(lazy.slots.iter().all(|slot| !slot.measured));
        assert!(lazy.slots.iter().all(|slot| slot.ops.is_empty()));
        assert!(lazy.height.is_finite() && lazy.height > 0.0);
        let promoted = lazy.promote_visible(
            &document,
            &palette(),
            &assets,
            "",
            &mut ts,
            ViewportSpec {
                scroll_y: 0.0,
                height: 200.0,
                overscan: 100.0,
            },
        );
        assert!(promoted > 0);
    }

    #[test]
    fn promote_all_matches_the_eager_layout_once() {
        let source = (0..24)
            .map(|index| format!("Paragraph {index}.\n\n"))
            .collect::<String>();
        let document = parse(&source);
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let eager = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        lazy.promote_all(&document, &palette(), &assets, "", &mut ts);
        assert_eq!(lazy.slots.len(), eager.slots.len());
        assert_eq!(
            lazy.slots.iter().map(|slot| slot.ops.len()).sum::<usize>(),
            eager.ops.len()
        );
        for (lazy, eager) in lazy.slots.iter().zip(&eager.slots) {
            assert!((lazy.height - eager.height).abs() < 1.0);
        }
    }

    #[test]
    fn measured_snapshots_follow_promotion_and_trimming() {
        let document = parse("# Heading\n\nParagraph.\n\nTail.\n");
        let palette = palette();
        let assets = AssetStore::default();
        let mut ts = TextSystem::default();
        let mut layout = LazyLayout::estimate(&document, 400.0, &palette);

        let promoted = layout.promote_for_snapshot(
            &document, &palette, &assets, "", &mut ts, 0.0, 10_000.0, 0.0, None,
        );
        assert!(promoted > 0);
        assert!(!layout.measured_snapshot().ops.is_empty());

        let trimmed = layout.trim_details(1_000_000.0, 1.0, 0.0, None);
        assert!(trimmed > 0);
        assert!(layout.measured_snapshot().ops.is_empty());
    }

    #[test]
    fn snapshot_keep_promotes_a_selection_outside_the_viewport() {
        let source = (0..6)
            .map(|index| format!("Paragraph {index}.\n\n"))
            .collect::<String>();
        let document = parse(&source);
        let palette = palette();
        let assets = AssetStore::default();
        let mut ts = TextSystem::default();
        let mut layout = LazyLayout::estimate(&document, 400.0, &palette);
        assert!(layout.slots[4].top > 1.0);

        let snapshot = layout.snapshot_keep(
            &document,
            &palette,
            &assets,
            "",
            &mut ts,
            0.0,
            1.0,
            0.0,
            Some((4, 4)),
        );
        assert!(layout.measured.contains(&0));
        assert!(layout.measured.contains(&4));
        assert!(!snapshot.ops.is_empty());
    }

    #[test]
    fn trimming_far_details_keeps_slot_geometry_stable() {
        let source = (0..40)
            .map(|index| format!("Paragraph {index} with enough text.\n\n"))
            .collect::<String>();
        let document = parse(&source);
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        let _ = lazy.snapshot(
            &document,
            &palette(),
            &assets,
            "",
            &mut ts,
            ViewportSpec {
                scroll_y: 0.0,
                height: lazy.height + 1.0,
                overscan: 0.0,
            },
        );
        let tops: Vec<f32> = lazy.slots.iter().map(|slot| slot.top).collect();
        let height = lazy.height;
        fn measured_set(lazy: &LazyLayout) -> Vec<usize> {
            lazy.measured.iter().copied().collect()
        }
        fn measured_slots(lazy: &LazyLayout) -> Vec<usize> {
            lazy.slots
                .iter()
                .enumerate()
                .filter(|(_, slot)| slot.measured)
                .map(|(index, _)| index)
                .collect()
        }
        assert_eq!(measured_set(&lazy), measured_slots(&lazy));
        let trimmed = lazy.trim_details(0.0, 100.0, 2.0, None);
        assert!(trimmed > 0);
        assert_eq!(measured_set(&lazy), measured_slots(&lazy));
        assert_eq!(
            lazy.slots.iter().map(|slot| slot.top).collect::<Vec<_>>(),
            tops
        );
        assert!((lazy.height - height).abs() < 0.001);
        assert!(
            lazy.slots
                .iter()
                .any(|slot| !slot.measured && slot.ops.is_empty())
        );
        let snapshot = lazy.snapshot(
            &document,
            &palette(),
            &assets,
            "",
            &mut ts,
            ViewportSpec {
                scroll_y: 0.0,
                height: 120.0,
                overscan: 120.0,
            },
        );
        assert!(!snapshot.ops.is_empty());
    }

    #[test]
    fn a_selection_range_survives_scrolling_and_trimming() {
        let source = (0..40)
            .map(|index| format!("Paragraph {index}.\n\n"))
            .collect::<String>();
        let document = parse(&source);
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        let keep = Some((10usize, 20usize));
        let snapshot = lazy.snapshot_keep(
            &document,
            &palette(),
            &assets,
            "",
            &mut ts,
            0.0,
            120.0,
            120.0,
            keep,
        );
        assert!(
            snapshot
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { slot, .. } if *slot == 10))
        );
        assert!(
            snapshot
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { slot, .. } if *slot == 20))
        );
        lazy.trim_details(0.0, 120.0, 1.0, keep);
        assert!(lazy.slots[10].measured && lazy.slots[20].measured);
    }

    #[test]
    fn promoting_a_slot_shifts_already_measured_detail() {
        let source = (0..24)
            .map(|index| format!("Paragraph {index} with enough text to fill a line.\n\n"))
            .collect::<String>();
        let document = parse(&source);
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        let viewport = 120.0;
        let bottom = (lazy.height - viewport).max(0.0);
        let _ = lazy.snapshot(
            &document,
            &palette(),
            &assets,
            "",
            &mut ts,
            ViewportSpec {
                scroll_y: bottom,
                height: viewport,
                overscan: viewport,
            },
        );
        let _ = lazy.snapshot(
            &document,
            &palette(),
            &assets,
            "",
            &mut ts,
            ViewportSpec {
                scroll_y: 0.0,
                height: viewport,
                overscan: viewport,
            },
        );
        let _ = lazy.snapshot(
            &document,
            &palette(),
            &assets,
            "",
            &mut ts,
            ViewportSpec {
                scroll_y: bottom,
                height: viewport,
                overscan: viewport,
            },
        );
        for slot in lazy.slots.iter().filter(|slot| slot.measured) {
            for op in &slot.ops {
                let (top, bottom) = draw_op_y_bounds(op);
                assert!(
                    top >= slot.top - 1.0 && bottom <= slot.top + slot.height + 1.0,
                    "stale slot detail: op {top}..{bottom}, slot {}..{}",
                    slot.top,
                    slot.top + slot.height
                );
            }
        }
    }

    #[test]
    fn a_fully_visible_lazy_snapshot_matches_the_eager_draw_list() {
        let document = parse(
            "# Title\n\nA paragraph.\n\n\
             - first\n- second\n\n```rust\nfn main() {}\n```\n\n\
             | a | b |\n| - | - |\n| 1 | 2 |\n",
        );
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let eager = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        let snapshot = lazy.snapshot(
            &document,
            &palette(),
            &assets,
            "",
            &mut ts,
            ViewportSpec {
                scroll_y: 0.0,
                height: lazy.height + 1.0,
                overscan: 0.0,
            },
        );
        assert_eq!(snapshot.ops.len(), eager.ops.len());
        assert_eq!(snapshot.links.len(), eager.links.len());
        assert!((snapshot.height - lazy.height).abs() < 0.001);
    }

    #[test]
    fn asset_invalidation_targets_slots_while_the_image_still_loads() {
        let document = parse("Before.\n\n![pic](pic.png)\n\nAfter.\n");
        let mut ts = TextSystem::default();
        let mut assets = AssetStore::default();
        let id = AssetStore::image_id("pic.png", "", (0.0, 0.0));
        assets.insert_test_loading_image(id);
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        lazy.promote_all(&document, &palette(), &assets, "", &mut ts);
        assert!(
            lazy.slots.iter().any(|slot| slot.assets.contains(&id)),
            "a loading image must still be recorded as a slot dependency"
        );
        let unrelated = id.wrapping_add(1);
        assert_eq!(
            lazy.invalidate_assets(&document, &palette(), &HashSet::from([unrelated])),
            0
        );
        assert_eq!(
            lazy.invalidate_assets(&document, &palette(), &HashSet::from([id])),
            1
        );
    }

    #[test]
    fn asset_invalidation_reaches_slots_after_their_details_are_trimmed() {
        let source = format!(
            "{}\n\n![pic](pic.png)\n",
            (0..12)
                .map(|index| format!("Paragraph {index}."))
                .collect::<Vec<_>>()
                .join("\n\n")
        );
        let document = parse(&source);
        let mut ts = TextSystem::default();
        let mut assets = AssetStore::default();
        let id = AssetStore::image_id("pic.png", "", (0.0, 0.0));
        assets.insert_test_loading_image(id);
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        lazy.promote_all(&document, &palette(), &assets, "", &mut ts);
        let image_slot = lazy
            .slots
            .iter()
            .position(|slot| slot.assets.contains(&id))
            .expect("the image slot must record its asset dependency");

        assert!(lazy.trim_details(0.0, 100.0, 0.0, None) > 0);
        assert!(!lazy.slots[image_slot].measured);
        assert!(lazy.slots[image_slot].assets.contains(&id));
        assert_eq!(
            lazy.invalidate_assets(&document, &palette(), &HashSet::from([id])),
            1
        );
        assert!(!lazy.slots[image_slot].measured);
        assert!(lazy.slots[image_slot].assets.contains(&id));

        lazy.reflow_width(&document, 500.0, &palette());
        assert!(lazy.slots[image_slot].assets.contains(&id));
        assert_eq!(
            lazy.invalidate_assets(&document, &palette(), &HashSet::from([id])),
            1
        );
    }

    #[test]
    fn an_aligned_html_image_floats_beside_the_next_heading() {
        let document = parse(
            "<a href=\"https://example.com\">\n\
             <img width=\"60px\" height=\"60px\" src=\"logo.svg\" align=\"right\" />\n\
             </a>\n\n# Marked\n",
        );
        assert_eq!(document.blocks.len(), 1, "{:?}", document.blocks);
        let mut assets = AssetStore::default();
        assets.insert_test_image(
            AssetStore::image_id("logo.svg", "", (60.0, 60.0)),
            (60.0, 60.0),
        );
        let layout = layout_document(
            &document,
            400.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let (text_x, text_y) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    layout: TextLayout::DWrite(_),
                    x,
                    y,
                    ..
                } if op_text(op).contains("Marked") => Some((*x, *y)),
                _ => None,
            })
            .expect("the heading text");
        let float = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Asset { rect, .. } => Some(*rect),
                _ => None,
            })
            .expect("the floated image");
        assert!(
            (text_x - 0.0).abs() < 0.5,
            "heading starts at the left edge"
        );
        assert!(
            (float.x + float.width - 400.0).abs() < 0.5,
            "the image is right-aligned: {float:?}"
        );
        assert!(
            (float.y - text_y).abs() < 0.5,
            "the image is top-aligned with the heading: {float:?} text_y={text_y}"
        );
        assert!((float.width - 60.0).abs() < 0.5 && (float.height - 60.0).abs() < 0.5);
    }

    #[test]
    fn a_float_that_does_not_fit_falls_back_to_the_inline_flow() {
        let document = parse(
            "<a href=\"https://example.com\">\n\
             <img width=\"60px\" height=\"60px\" src=\"logo.svg\" align=\"right\" />\n\
             </a>\n\n# Marked\n",
        );
        let mut assets = AssetStore::default();
        assets.insert_test_image(
            AssetStore::image_id("logo.svg", "", (60.0, 60.0)),
            (60.0, 60.0),
        );
        let layout = layout_document(
            &document,
            70.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        assert!(
            layout.ops.iter().any(
                |op| matches!(op, DrawOp::Asset { rect, .. } if (rect.width - 60.0).abs() < 0.5)
            ),
            "the narrow layout dropped the image"
        );
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { .. } if op_text(op).contains("Marked")))
        );
    }

    #[test]
    fn list_item_estimate_uses_the_measured_item_gap() {
        let tight = parse("- one\n- two\n");
        let Block::List { items, .. } = &tight.blocks[0] else {
            panic!("expected a list");
        };
        assert!((estimate_list_item_gap(&items[0], &palette()) - 4.0).abs() < 0.01);

        let loose = parse("- one\n\n- two\n");
        let Block::List { items, .. } = &loose.blocks[0] else {
            panic!("expected a list");
        };
        assert!((estimate_list_item_gap(&items[0], &palette()) - 16.0).abs() < 0.01);
    }

    #[test]
    fn inline_code_size_follows_the_surrounding_text() {
        let document = parse("# A `small` heading\n\nBody `small` text.\n");
        let layout = layout_document(
            &document,
            480.0,
            &palette(),
            &AssetStore::default(),
            "",
            &mut TextSystem::default(),
        );
        let mut code_sizes: Vec<f32> = layout
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text {
                    layout: TextLayout::DWrite(text),
                    ..
                } => Some(
                    text.ranges
                        .iter()
                        .filter(|range| range.background.is_some())
                        .map(|range| range.size),
                ),
                _ => None,
            })
            .flatten()
            .collect();
        code_sizes.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(code_sizes.len(), 2, "{code_sizes:?}");
        let body = palette().base_size * 0.9;
        let heading = palette().heading_sizes[0] * 0.9;
        assert!((code_sizes[0] - body).abs() < 0.01, "{code_sizes:?}");
        assert!((code_sizes[1] - heading).abs() < 0.01, "{code_sizes:?}");
    }

    #[test]
    fn layout_records_heading_and_html_anchor_positions() {
        let document = parse(
            "intro

# Section

<a name=\"target\"></a>

text
",
        );
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let section = layout
            .anchors
            .get("section")
            .copied()
            .expect("heading slug");
        let target = layout.anchors.get("target").copied().expect("html anchor");
        assert!(section > 0.0, "the heading follows the intro: {section}");
        assert!(target > section, "the anchor follows the heading: {target}");
    }

    #[test]
    fn lazy_layout_resolves_anchors_from_slot_tops() {
        let document = parse("intro\n\n# Section\n\n<a name=\"target\"></a>\n\ntext\n");
        let lazy = LazyLayout::estimate(&document, 420.0, &palette());
        let section_block = document.anchors["section"];
        let target_block = document.anchors["target"];
        assert_eq!(
            lazy.anchor_position(&document, "section"),
            Some(lazy.slots[section_block].top)
        );
        assert_eq!(
            lazy.anchor_position(&document, "target"),
            Some(lazy.slots[target_block].top)
        );
        assert!(lazy.anchor_position(&document, "missing").is_none());
    }

    #[test]
    fn lazy_heading_spacing_matches_eager_layout() {
        let document = parse("## A\n\n## B\n\nParagraph.\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let eager = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let mut lazy = LazyLayout::estimate(&document, 420.0, &palette());
        lazy.promote_all(&document, &palette(), &assets, "", &mut ts);

        let positions = |ops: &mut dyn Iterator<Item = &DrawOp>| {
            ops.filter_map(|op| match op {
                DrawOp::Text { y, .. } if !op_text(op).trim().is_empty() => {
                    Some((op_text(op).trim().to_string(), *y))
                }
                _ => None,
            })
            .collect::<std::collections::HashMap<_, _>>()
        };
        let eager_positions = positions(&mut eager.ops.iter());
        let mut lazy_ops = lazy.slots.iter().flat_map(|slot| slot.ops.iter());
        let lazy_positions = positions(&mut lazy_ops);
        for (text, y) in &eager_positions {
            let lazy_y = lazy_positions
                .get(text)
                .unwrap_or_else(|| panic!("missing lazy text {text:?}"));
            assert!(
                (lazy_y - y).abs() < 0.5,
                "{text:?} eager y={y} lazy y={lazy_y}"
            );
        }
        assert!((lazy.height - eager.height).abs() < 0.5);
    }

    #[test]
    fn a_single_slot_layout_matches_its_eager_slice() {
        let document = parse(
            "# Title\n\nA paragraph with [a link](https://example.com).\n\n\
             - first\n- second\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n\
             | a | b |\n| - | - |\n| 1 | 2 |\n",
        );
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let eager = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        for slot in &eager.slots {
            let slot_layout = layout_slot(
                slot.block,
                &document.blocks[slot.block],
                slot.top,
                420.0,
                SlotResources {
                    palette: &palette(),
                    assets: &assets,
                    base_url: "",
                    ts: &mut ts,
                },
            );
            assert_eq!(
                slot_layout.ops.len(),
                slot.op_end - slot.op_start,
                "block {} op count",
                slot.block
            );
            // Table/code borders can contribute a half-pixel to the eager op bounds.
            assert!(
                (slot_layout.height - slot.height).abs() < 1.0,
                "block {} height {} vs {}",
                slot.block,
                slot_layout.height,
                slot.height
            );
        }
    }

    #[test]
    fn lays_out_paragraph_headings_and_links() {
        let document = parse("# Title\n\nHello [link](https://example.com) world.\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        assert!(layout.height > 0.0);
        assert!(
            layout
                .links
                .iter()
                .any(|link| link.url.as_ref() == "https://example.com")
        );
        assert!(matches!(layout.ops.first(), Some(DrawOp::Text { .. })));
    }

    #[test]
    fn loading_images_reserve_no_space() {
        let document = parse(
            "![alt](https://example.com/pic.png)
",
        );
        let mut assets = AssetStore::default();
        assets.insert_test_loading_image(AssetStore::image_id(
            "https://example.com/pic.png",
            "",
            (0.0, 0.0),
        ));
        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        assert!(layout.height.abs() < 0.01);
        assert!(
            !layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Asset { .. }))
        );
        assert!(
            !layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { .. } if op_text(op).contains("alt")))
        );
    }

    #[test]
    fn image_inside_link_registers_the_image_as_a_link() {
        let document = parse(
            "before [![alt](https://example.com/pic.png)](https://example.com/target) after
",
        );
        let mut assets = AssetStore::default();
        assets.insert_test_image(
            AssetStore::image_id("https://example.com/pic.png", "", (0.0, 0.0)),
            (100.0, 50.0),
        );
        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let link = layout
            .links
            .iter()
            .find(|link| link.url.as_ref() == "https://example.com/target")
            .expect("the image link");
        assert!((link.rect.width - 100.0).abs() < 0.5, "{link:?}");
        assert!((link.rect.height - 50.0).abs() < 0.5, "{link:?}");
        assert!(layout.ops.iter().any(
            |op| matches!(op, DrawOp::Asset { rect, .. } if (rect.width - 100.0).abs() < 0.5)
        ));
        assert!(
            !layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { .. } if op_text(op).contains("alt"))),
            "a loaded image must not also render its alt text"
        );
    }

    #[test]
    fn pending_linked_image_does_not_show_alt_text() {
        let document = parse("[![alt](https://example.com/pic.png)](https://example.com/target)\n");
        for loading in [false, true] {
            let mut assets = AssetStore::default();
            if loading {
                assets.insert_test_loading_image(AssetStore::image_id(
                    "https://example.com/pic.png",
                    "",
                    (0.0, 0.0),
                ));
            }
            let layout = layout_document(
                &document,
                420.0,
                &palette(),
                &assets,
                "",
                &mut TextSystem::default(),
            );
            assert!(
                !layout
                    .ops
                    .iter()
                    .any(|op| matches!(op, DrawOp::Text { .. } if op_text(op).contains("alt"))),
                "alt text appeared while the image was still pending (loading={loading})"
            );
        }
    }

    #[test]
    fn incomplete_image_placeholder_shows_only_alt_text() {
        let document = parse("before ![alt](streamdown:incomplete-image) after\n");
        let assets = AssetStore::default();
        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { .. } if op_text(op).contains("alt"))),
            "the streaming placeholder should render its alt text"
        );
        assert!(
            !layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Asset { .. })),
            "the streaming placeholder must not request an image asset"
        );
        assert!(
            !layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { .. } if op_text(op).contains("streamdown:")))
        );

        let document = parse("![](streamdown:incomplete-image)\n");
        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        assert!(
            !layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { .. } if op_text(op).contains("streamdown:"))),
            "an empty alt must not fall back to the placeholder URL"
        );
    }

    #[test]
    fn failed_linked_image_shows_alt_text() {
        let document = parse("[![alt](https://example.com/pic.png)](https://example.com/target)\n");
        let mut assets = AssetStore::default();
        assets.insert_test_failed_image(AssetStore::image_id(
            "https://example.com/pic.png",
            "",
            (0.0, 0.0),
        ));
        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Text { .. } if op_text(op).contains("alt"))),
            "the failed image should fall back to its alt text"
        );
        assert!(
            !layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Asset { .. }))
        );

        // Without alt text, the URL itself is the visible link instead of an empty gap.
        let document = parse("![](https://example.com/pic.png)\n");
        let mut assets = AssetStore::default();
        assets.insert_test_failed_image(AssetStore::image_id(
            "https://example.com/pic.png",
            "",
            (0.0, 0.0),
        ));
        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        assert!(
            layout.ops.iter().any(|op| matches!(
                op,
                DrawOp::Text { .. } if op_text(op).contains("https://example.com/pic.png")
            )),
            "the URL should be shown when the image has no alt text"
        );
        assert!(
            layout
                .links
                .iter()
                .any(|link| link.url.as_ref() == "https://example.com/pic.png")
        );
    }

    #[test]
    fn html_image_inside_link_is_clickable() {
        let document = parse(
            r#"<a href="https://example.com/target"><img src="https://example.com/pic.png" width=125></a>"#,
        );
        let mut assets = AssetStore::default();
        assets.insert_test_image(
            AssetStore::image_id("https://example.com/pic.png", "", (125.0, 0.0)),
            (200.0, 100.0),
        );
        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let link = layout
            .links
            .iter()
            .find(|link| link.url.as_ref() == "https://example.com/target")
            .expect("the image link");
        assert!((link.rect.width - 125.0).abs() < 0.5, "{link:?}");
        assert!((link.rect.height - 62.5).abs() < 0.5, "{link:?}");
    }

    #[test]
    fn centered_html_heading_images_are_centered() {
        let document = parse(
            r#"<h6 align="center">

<a href="https://example.com/a"><img src="a.svg" alt="A"></a> <a href="https://example.com/b"><img src="b.svg" alt="B"></a> <a href="https://example.com/c"><img src="c.svg" alt="C"></a>

</h6>
"#,
        );
        let mut assets = AssetStore::default();
        for name in ["a.svg", "b.svg", "c.svg"] {
            assets.insert_test_image(AssetStore::image_id(name, "", (0.0, 0.0)), (20.0, 20.0));
        }
        let layout = layout_document(
            &document,
            600.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let rects: Vec<Rect> = layout
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Asset { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        assert_eq!(rects.len(), 3, "{rects:?}");
        let left = rects
            .iter()
            .map(|rect| rect.x)
            .fold(f32::INFINITY, f32::min);
        let right = rects
            .iter()
            .map(|rect| rect.right())
            .fold(f32::NEG_INFINITY, f32::max);
        // The inline boxes include their 4 DIP right margins, which CSS also centres;
        // the glyph rectangles consequently sit a few DIPs left of the geometric centre.
        assert!(
            ((left + right) * 0.5 - 300.0).abs() < 8.0,
            "image row is not centered: {rects:?}"
        );
    }

    #[test]
    fn table_cells_are_vertically_centred_in_the_row() {
        let document =
            parse("| short | a much longer heading that wraps |\n| - | - |\n| one | two |\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 220.0, &palette(), &assets, "", &mut ts);
        let find = |needle: &str| {
            layout.ops.iter().find_map(|op| match op {
                DrawOp::Text {
                    y,
                    layout: TextLayout::DWrite(text),
                    ..
                } if op_text(op).starts_with(needle) => Some((*y, text.height)),
                _ => None,
            })
        };
        let (short_y, short_height) = find("short").expect("the short header cell");
        let (long_y, long_height) = find("a much").expect("the wrapping header cell");
        assert!(
            long_height > short_height * 1.5,
            "the long heading did not wrap"
        );
        let short_center = short_y + short_height * 0.5;
        let long_center = long_y + long_height * 0.5;
        assert!(
            (short_center - long_center).abs() < 0.5,
            "cell centres differ: short={short_center} long={long_center}"
        );
    }

    #[test]
    fn table_cells_use_the_paragraph_line_height() {
        let mut palette = palette();
        palette.paragraph_line_height = palette.base_size * 1.5;
        let document =
            parse("| short | a much longer heading that wraps |\n| - | - |\n| one | two |\n");
        let layout = layout_document(
            &document,
            220.0,
            &palette,
            &AssetStore::default(),
            "",
            &mut TextSystem::default(),
        );
        let height = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    layout: TextLayout::DWrite(text),
                    ..
                } if op_text(op).starts_with("a much") => Some(text.height),
                _ => None,
            })
            .expect("the wrapping header cell");
        let lines = (height / palette.paragraph_line_height).round().max(1.0);
        assert!(lines >= 2.0, "the heading did not wrap: {height}");
        assert!(
            (height - lines * palette.paragraph_line_height).abs() < 0.5,
            "cell height {height} does not follow the paragraph leading {}",
            palette.paragraph_line_height
        );
    }

    #[test]
    fn table_cell_images_are_vertically_centred() {
        let document = parse(
            "| badge | text |
| - | - |
| ![badge](badge.svg) | one two three four five six seven eight nine |
",
        );
        let mut assets = AssetStore::default();
        let id = AssetStore::image_id("badge.svg", "", (0.0, 0.0));
        assets.insert_test_image(id, (80.0, 20.0));
        let layout = layout_document(
            &document,
            220.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let image = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Asset { rect, .. } if (rect.width - 80.0).abs() < 0.5 => Some(*rect),
                _ => None,
            })
            .expect("the table image");
        let (text_y, text_height) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    y,
                    layout: TextLayout::DWrite(text),
                    ..
                } if op_text(op).starts_with("one two") => Some((*y, text.height)),
                _ => None,
            })
            .expect("the text cell");
        let cell_center = text_y + text_height * 0.5;
        let image_center = image.y + image.height * 0.5;
        assert!(
            (image_center - cell_center).abs() < 0.5,
            "image centre {image_center} differs from cell centre {cell_center}"
        );
    }

    #[test]
    fn table_cell_images_keep_the_text_baseline() {
        let document = parse(
            "| h | h |
| - | - |
| ![badge](badge.svg) label | other |
",
        );
        let mut assets = AssetStore::default();
        let id = AssetStore::image_id("badge.svg", "", (0.0, 0.0));
        assets.insert_test_image(id, (80.0, 20.0));
        let layout = layout_document(
            &document,
            300.0,
            &palette(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let image = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Asset { rect, .. } if (rect.width - 80.0).abs() < 0.5 => Some(*rect),
                _ => None,
            })
            .expect("the mixed-cell image");
        let (text_y, baseline) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    y,
                    layout: TextLayout::DWrite(text),
                    ..
                } if op_text(op).contains("label") => {
                    text.line_baseline_at(0.0).map(|baseline| (*y, baseline))
                }
                _ => None,
            })
            .expect("the mixed-cell text");
        assert!(
            (image.y + image.height - (text_y + baseline)).abs() < 0.5,
            "image bottom must sit on the text baseline"
        );
    }

    #[test]
    fn lays_out_code_and_tables() {
        let document = parse("```rust\nfn main() {}\n```\n\n| a | b |\n| - | - |\n| 1 | 2 |\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 480.0, &palette(), &assets, "", &mut ts);
        assert!(layout.height > 0.0);
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Fill { .. }))
        );
        assert!(
            layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Stroke { .. }))
        );
    }

    #[test]
    fn inline_code_inside_a_link_uses_the_link_color() {
        let document = parse("[`code`](https://example.com)\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let palette = palette();
        let layout = layout_document(&document, 420.0, &palette, &assets, "", &mut ts);
        let mut code_ranges = 0;
        for op in &layout.ops {
            let DrawOp::Text {
                layout: TextLayout::DWrite(text),
                ..
            } = op
            else {
                continue;
            };
            for range in &text.ranges {
                if range.link.as_deref() != Some("https://example.com") {
                    continue;
                }
                assert_eq!(range.color, palette.link);
                let background = range.background.expect("the inline-code chip");
                assert_eq!(background, palette.inline_code_background);
                code_ranges += 1;
            }
        }
        assert!(code_ranges > 0, "the inline code span was not found");
    }

    #[test]
    fn mark_draws_a_background_without_inline_code_chrome() {
        let document = parse("a ==marked== b\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let palette = palette();
        let layout = layout_document(&document, 420.0, &palette, &assets, "", &mut ts);
        let (op_x, text) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    x,
                    layout: TextLayout::DWrite(text),
                    ..
                } if op_text(op) == "a marked b" => Some((*x, text)),
                _ => None,
            })
            .expect("the paragraph");
        let range = text
            .ranges
            .iter()
            .find(|range| range.highlight.is_some())
            .expect("the highlight range");
        assert_eq!(range.color, palette.text);
        assert!(
            palette.mark_background.a < 1.0,
            "the mark fill must be translucent"
        );
        let metric = text.hit_test_range(range.start_utf16, range.len_utf16)[0];
        let fill = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Fill { rect, color, .. } if *color == palette.mark_background => {
                    Some(*rect)
                }
                _ => None,
            })
            .expect("the highlight fill");
        assert!((fill.x - (op_x + metric.left)).abs() < 0.01);
        assert!((fill.width - metric.width).abs() < 0.01);
        assert!(
            !layout.ops.iter().any(|op| matches!(
                op,
                DrawOp::Stroke { color, .. } if *color == palette.inline_code_border
            )),
            "mark must not draw the inline-code border"
        );
    }

    #[test]
    fn inline_code_after_a_hard_break_starts_at_the_content_edge() {
        let document = parse(
            "- [MD2Card](https://md2card.com/zh) - text<br>
  `Web`
",
        );
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let palette = palette();
        let layout = layout_document(&document, 420.0, &palette, &assets, "", &mut ts);
        let text_x = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { x, .. } if op_text(op).contains("MD2Card") => Some(*x),
                _ => None,
            })
            .expect("the list item text");
        let chip = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Fill { rect, color, .. } if *color == palette.inline_code_background => {
                    Some(*rect)
                }
                _ => None,
            })
            .expect("the inline-code chip");
        assert!(
            (chip.x - text_x).abs() < 0.5,
            "the chip starts at {}, content at {text_x}",
            chip.x
        );
    }

    #[test]
    fn the_inline_code_chip_reserves_padding_and_draws_a_border() {
        let document = parse("a `code` b\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let palette = palette();
        let layout = layout_document(&document, 420.0, &palette, &assets, "", &mut ts);
        let (op_x, text) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    x,
                    layout: TextLayout::DWrite(text),
                    ..
                } if op_text(op) == "a code b" => Some((*x, text)),
                _ => None,
            })
            .expect("the paragraph");
        let range = text
            .ranges
            .iter()
            .find(|range| range.background.is_some())
            .expect("the inline-code range");
        let metrics = text.hit_test_range(range.start_utf16, range.len_utf16);
        assert_eq!(metrics.len(), 1, "the snippet fits on one line");
        let metric = metrics[0];

        let fill = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Fill { rect, color, .. } if *color == palette.inline_code_background => {
                    Some(*rect)
                }
                _ => None,
            })
            .expect("the chip fill");
        // The pads reserve 4 DIP on each side of the glyph run.
        assert!((fill.x - (op_x + metric.left - 4.0)).abs() < 0.01);
        assert!((fill.width - (metric.width + 8.0)).abs() < 0.01);

        let stroke = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Stroke { rect, color, .. } if *color == palette.inline_code_border => {
                    Some(*rect)
                }
                _ => None,
            })
            .expect("the chip border");
        assert!((stroke.x - (fill.x + 0.5)).abs() < 0.01);
        assert!((stroke.width - (fill.width - 1.0)).abs() < 0.01);
    }

    #[test]
    fn quote_content_is_inset_by_the_bar_and_left_padding() {
        let document = parse("> quoted text\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let mut palette = palette();
        palette.paragraph_line_height = palette.base_size * 1.5;
        let layout = layout_document(&document, 420.0, &palette, &assets, "", &mut ts);
        let (x, text_height) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    x,
                    layout: TextLayout::DWrite(text),
                    ..
                } if op_text(op).contains("quoted") => Some((*x, text.height)),
                _ => None,
            })
            .expect("the quote text");
        let expected_x = 4.0 + palette.quote_padding.left;
        assert!(
            (x - expected_x).abs() < 0.5,
            "quote text starts at {x}, expected {expected_x}"
        );
        let bar = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Fill { rect, .. }
                    if rect.x.abs() < 0.5 && (rect.width - 4.0).abs() < 0.5 =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .expect("the 4 DIP quote bar");
        assert!(
            (bar.height - text_height).abs() < 0.5,
            "the quote bar must end at the text line, not include its margin: {bar:?} text={text_height}"
        );
    }

    #[test]
    fn a_plain_quote_bar_matches_the_checked_checkbox_fill() {
        let document = parse("> quoted text\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let palette = palette();
        let layout = layout_document(&document, 420.0, &palette, &assets, "", &mut ts);
        let expected = palette.checkbox_checked_background;
        assert!(
            layout.ops.iter().any(|op| matches!(
                op,
                DrawOp::Fill { color, radius, .. } if *color == expected && *radius > 0.0
            )),
            "the quote bar must be a rounded accent fill"
        );
        assert_eq!(palette.quote_bar, expected);
        assert_eq!(
            Palette::dark().quote_bar,
            Palette::dark().checkbox_checked_background
        );
    }

    #[test]
    fn admonitions_render_an_infobar_surface() {
        let document = parse("> [!WARNING]\n> body\n");
        let palette = palette();
        let layout = layout_document(
            &document,
            420.0,
            &palette,
            &AssetStore::default(),
            "",
            &mut TextSystem::default(),
        );
        let label = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { y, .. } if op_text(op).contains("Warning") => Some(*y),
                _ => None,
            })
            .expect("the admonition label");
        let body = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { layout, y, .. } if op_text(op).contains("body") => {
                    Some((*y, layout.height()))
                }
                _ => None,
            })
            .expect("the admonition body");
        assert!(label < body.0, "the header must be above the body");
        let background = palette.admonition_background(AdmonitionKind::Warning);
        let surface = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Fill { rect, color, .. } if *color == background => Some(*rect),
                _ => None,
            })
            .expect("the warning surface fill");
        let bottom_inset = (surface.y + surface.height) - (body.0 + body.1);
        assert!(
            (bottom_inset - palette.admonition_padding.bottom).abs() < 0.5,
            "the boxed admonition must use only its bottom padding as the inset; \
             got {bottom_inset}, expected {}",
            palette.admonition_padding.bottom
        );
        assert!(
            layout.ops.iter().any(|op| matches!(
                op,
                DrawOp::Fill { rect, color, radius }
                    if *color == background
                        && (*radius - palette.admonition_radius).abs() < 0.5
                        && rect.width > 50.0
            )),
            "the warning surface must be a rounded, tinted fill"
        );
        assert!(
            layout.ops.iter().any(|op| matches!(
                op,
                DrawOp::Stroke { rect, color, width, radius, .. }
                    if *color == palette.table_border
                        && (*width - 1.0).abs() < 0.5
                        && (*radius - palette.admonition_radius).abs() < 0.5
                        && rect.width > 50.0
            )),
            "the warning surface must have a hairline border"
        );
        let accent = palette.admonition_color(AdmonitionKind::Warning);
        assert!(
            !layout.ops.iter().any(|op| matches!(
                op,
                DrawOp::Fill { rect, color, .. }
                    if *color == accent && (rect.width - 4.0).abs() < 0.5
            )),
            "alerts must not draw the legacy left bar"
        );
    }

    #[test]
    fn admonition_marks_use_icon_font_glyphs() {
        let document = parse("> [!NOTE]\n> body\n\n> [!CAUTION]\n> body\n");
        let layout = layout_document(
            &document,
            420.0,
            &palette(),
            &AssetStore::default(),
            "",
            &mut TextSystem::default(),
        );
        let icons: Vec<String> = layout
            .ops
            .iter()
            .filter(|op| matches!(op, DrawOp::Text { .. }))
            .map(op_text)
            .filter(|text| {
                let mut chars = text.chars();
                chars
                    .next()
                    .is_some_and(|c| ('\u{e000}'..='\u{f8ff}').contains(&c))
                    && chars.next().is_none()
            })
            .collect();
        assert!(
            icons.iter().any(|text| text == "\u{e946}"),
            "the note mark must use the info glyph"
        );
        assert!(
            icons.iter().any(|text| text == "\u{e711}"),
            "the caution mark must use the cancel glyph"
        );
        assert!(
            !layout
                .ops
                .iter()
                .any(|op| matches!(op, DrawOp::Line { .. })),
            "admonition icons must not be hand-drawn lines"
        );
    }

    #[test]
    fn note_and_important_admonitions_use_distinct_accents() {
        let mut light = palette();
        light.link = Rgba::rgb(0x46, 0x17, 0xb4);
        assert_eq!(
            light.admonition_color(AdmonitionKind::Note),
            Rgba::rgb(0x00, 0x67, 0xc0)
        );
        assert_eq!(
            light.admonition_color(AdmonitionKind::Important),
            Rgba::rgb(0x61, 0x5f, 0xd3)
        );
        let mut dark = Palette::dark();
        dark.link = Rgba::rgb(0x46, 0x17, 0xb4);
        assert_eq!(
            dark.admonition_color(AdmonitionKind::Note),
            Rgba::rgb(0x44, 0x93, 0xf8)
        );
        assert_eq!(
            dark.admonition_color(AdmonitionKind::Important),
            Rgba::rgb(0x6b, 0x69, 0xd6)
        );
    }

    #[test]
    fn list_bullet_shares_the_first_text_line_top() {
        let document = parse("- first item\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let texts: Vec<(f32, String)> = layout
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text { y, .. } => Some((*y, op_text(op))),
                _ => None,
            })
            .collect();
        let bullet = texts.iter().find(|(_, text)| *text == "\u{2022}");
        let item = texts.iter().find(|(_, text)| text.contains("first"));
        let (Some((bullet_y, _)), Some((item_y, _))) = (bullet, item) else {
            panic!("missing list text ops: {texts:?}");
        };
        assert!(
            (bullet_y - item_y).abs() < 0.5,
            "bullet y={bullet_y} item y={item_y}: {texts:?}"
        );
    }

    #[test]
    fn ordered_list_markers_are_right_aligned() {
        let document = parse("8. eight\n9. nine\n10. ten\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let text_op = |needle: &str| {
            layout.ops.iter().find_map(|op| match op {
                DrawOp::Text { x, layout, .. } if op_text(op) == needle => {
                    Some((*x, layout.width()))
                }
                _ => None,
            })
        };
        let (x9, width9) = text_op("9.").expect("the 9 marker");
        let (x10, width10) = text_op("10.").expect("the 10 marker");
        assert!(
            (x9 + width9 - (x10 + width10)).abs() < 0.5,
            "marker right edges differ: 9 at {x9}+{width9}, 10 at {x10}+{width10}"
        );
        let (x_nine, _) = text_op("nine").expect("the 9 item");
        let (x_ten, _) = text_op("ten").expect("the 10 item");
        assert!(
            (x_nine - x_ten).abs() < 0.5,
            "item text starts differ: nine at {x_nine}, ten at {x_ten}"
        );
    }

    #[test]
    fn list_bullet_baseline_follows_a_tall_inline_image() {
        let document = parse("- ![alt](https://example.com/pic.png) item\n");
        let mut assets = AssetStore::default();
        assets.insert_test_image(
            AssetStore::image_id("https://example.com/pic.png", "", (0.0, 0.0)),
            (30.0, 30.0),
        );
        let mut ts = TextSystem::default();
        let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
        let mut bullet = None;
        let mut item = None;
        let mut texts = Vec::new();
        for op in &layout.ops {
            let DrawOp::Text { layout, y, .. } = op else {
                continue;
            };
            let text = op_text(op);
            texts.push((*y, text.clone()));
            let baseline = layout.first_baseline().map(|baseline| *y + baseline);
            if text == "\u{2022}" {
                bullet = baseline;
            } else if text.contains("item") {
                item = baseline;
            }
        }
        let (bullet, item) = (
            bullet.unwrap_or_else(|| panic!("bullet: {texts:?}")),
            item.unwrap_or_else(|| panic!("item text: {texts:?}")),
        );
        assert!(
            (bullet - item).abs() < 0.5,
            "bullet baseline={bullet}, item baseline={item}"
        );
    }

    #[test]
    fn task_markers_are_drawn_as_winui_checkboxes() {
        let document = parse("- [x] done\n- [ ] todo\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let palette = palette();
        let layout = layout_document(&document, 420.0, &palette, &assets, "", &mut ts);
        let is_box = |op: &&DrawOp| {
            matches!(
                op,
                DrawOp::Fill { rect, .. }
                    if (rect.width - 16.0).abs() < 0.5 && (rect.height - 16.0).abs() < 0.5
            )
        };
        assert_eq!(
            layout.ops.iter().filter(is_box).count(),
            2,
            "each checkbox has a 16 DIP filled box"
        );
        assert!(
            layout.ops.iter().any(|op| matches!(
                op,
                DrawOp::Fill { rect, color, radius }
                    if (rect.width - 16.0).abs() < 0.5
                        && *color == palette.checkbox_checked_background
                        && (*radius - palette.checkbox_radius).abs() < 0.5
            )),
            "the checked box must be filled with the accent"
        );
        assert!(
            layout.ops.iter().any(|op| matches!(
                op,
                DrawOp::Fill { rect, color, .. }
                    if (rect.width - 16.0).abs() < 0.5
                        && *color == palette.checkbox_background
            )),
            "the unchecked box must keep the neutral fill"
        );
        let strokes = layout
            .ops
            .iter()
            .filter(|op| matches!(op, DrawOp::Stroke { .. }))
            .count();
        assert_eq!(strokes, 1, "only the unchecked box gets a border");
        let lines: Vec<&DrawOp> = layout
            .ops
            .iter()
            .filter(|op| matches!(op, DrawOp::Line { .. }))
            .collect();
        assert_eq!(
            lines.len(),
            2,
            "the checked task gets a two-stroke check mark"
        );
        assert!(
            lines.iter().all(|op| matches!(
                op,
                DrawOp::Line { color, .. } if *color == palette.checkbox_checked_foreground
            )),
            "the check mark must use the on-accent colour"
        );
        let caps = layout
            .ops
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    DrawOp::Fill { rect, color, .. }
                        if (rect.width - 1.8).abs() < 0.05
                            && (rect.height - 1.8).abs() < 0.05
                            && *color == palette.checkbox_checked_foreground
                )
            })
            .count();
        assert_eq!(caps, 3, "the check ends and joint must be round-capped");
        assert!(
            layout.ops.iter().all(|op| !matches!(
                op,
                DrawOp::Text { .. } if op_text(op).contains('\u{2610}')
                    || op_text(op).contains('\u{2611}')
            )),
            "the marker must not fall back to a text checkbox glyph"
        );
    }

    #[test]
    fn explicit_image_dimensions_win_over_the_natural_size() {
        assert_eq!(
            fit_image((1000.0, 500.0), None, Some(125.0), None, 400.0, 0.0),
            Some((125.0, 62.5))
        );
        assert_eq!(
            fit_image((1000.0, 500.0), None, Some(125.0), Some(40.0), 400.0, 0.0),
            Some((125.0, 40.0))
        );
        assert_eq!(
            fit_image((1000.0, 500.0), None, None, None, 400.0, 0.0),
            Some((400.0, 200.0))
        );
        assert_eq!(
            fit_image(
                (1000.0, 500.0),
                Some((1000.0, 500.0)),
                Some(125.0),
                None,
                100.0,
                0.0
            ),
            Some((100.0, 50.0))
        );
    }

    #[test]
    fn table_columns_use_natural_widths() {
        let widths = allocate_columns(&[1000.0, 100.0, 100.0], 600.0, 24.0);
        assert_eq!(widths.len(), 3);
        assert!((widths[0] - 400.0).abs() < 0.01, "{widths:?}");
        assert!((widths[1] - 100.0).abs() < 0.01, "{widths:?}");
        assert!((widths[2] - 100.0).abs() < 0.01, "{widths:?}");

        let widths = allocate_columns(&[100.0, 100.0], 600.0, 24.0);
        assert!((widths[0] - 100.0).abs() < 0.01, "{widths:?}");
        assert!((widths[1] - 100.0).abs() < 0.01, "{widths:?}");
    }

    #[test]
    fn narrow_tables_do_not_fill_the_document_width() {
        let document = parse("| a | b |\n|---|---|\n| 1 | 2 |\n");
        let layout = layout_document(
            &document,
            600.0,
            &palette(),
            &AssetStore::default(),
            "",
            &mut TextSystem::default(),
        );
        let table_width = layout
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Line {
                    from, to, color, ..
                } if *color == palette().table_border && from.1 == to.1 => {
                    Some((to.0 - from.0).abs())
                }
                _ => None,
            })
            .fold(0.0, f32::max);
        assert!(
            table_width > 0.0 && table_width < 200.0,
            "a small table must stay at its natural width, got {table_width}"
        );
    }

    #[test]
    fn style_metrics_reach_the_code_block_layout() {
        let document = parse("before\n\n```\ncode\n```\n\nafter\n");
        let assets = AssetStore::default();
        let mut compact = Palette::light();
        compact.code_padding = Edges::new(0.0, 0.0, 0.0, 0.0);
        compact.code_margin = Edges::new(0.0, 0.0, 0.0, 0.0);
        compact.paragraph_spacing = 0.0;
        let mut roomy = compact.clone();
        roomy.code_padding = Edges::new(20.0, 20.0, 20.0, 20.0);
        roomy.code_margin = Edges::new(0.0, 30.0, 0.0, 30.0);

        let compact_height = layout_document(
            &document,
            480.0,
            &compact,
            &assets,
            "",
            &mut TextSystem::default(),
        )
        .height;
        let roomy_height = layout_document(
            &document,
            480.0,
            &roomy,
            &assets,
            "",
            &mut TextSystem::default(),
        )
        .height;
        assert!(
            roomy_height > compact_height + 80.0,
            "padding and margins must affect the code block"
        );
    }

    #[test]
    fn narrow_width_wraps_instead_of_panicking() {
        let document =
            parse("A very long paragraph that must wrap many times on a narrow control.\n");
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 40.0, &palette(), &assets, "", &mut ts);
        assert!(layout.height > 0.0);
    }

    #[test]
    fn heading_and_paragraph_margins_collapse() {
        let source = "## Parent\n\n### Child\n\nbody\n\n## Next\n";
        let document = parse(source);
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 480.0, &palette(), &assets, "", &mut ts);
        let mut positions = std::collections::HashMap::new();
        for op in &layout.ops {
            if let DrawOp::Text {
                y,
                layout: TextLayout::DWrite(text),
                ..
            } = op
            {
                positions.insert(op_text(op).trim().to_string(), (*y, text.height));
            }
        }
        let parent = positions["Parent"];
        let child = positions["Child"];
        let body = positions["body"];
        let next = positions["Next"];
        assert!(
            parent.0.abs() < 0.5,
            "the first heading keeps its top margin"
        );
        assert!(
            (child.0 - (parent.0 + parent.1 + 24.0)).abs() < 0.5,
            "heading-to-heading gap should collapse to 24: {parent:?} {child:?}"
        );
        assert!(
            (next.0 - (body.0 + body.1 + 24.0)).abs() < 0.5,
            "paragraph-to-heading gap should collapse to 24: {body:?} {next:?}"
        );
    }

    #[test]
    fn tight_and_loose_lists_use_different_item_spacing() {
        fn item_positions(source: &str) -> (f32, f32) {
            let document = parse(source);
            let mut ts = TextSystem::default();
            let assets = AssetStore::default();
            let layout = layout_document(&document, 420.0, &palette(), &assets, "", &mut ts);
            let mut first = None;
            let mut second = None;
            for op in &layout.ops {
                if let DrawOp::Text {
                    y,
                    layout: TextLayout::DWrite(text),
                    ..
                } = op
                {
                    let source = op_text(op);
                    if source.contains("one") {
                        first = Some((*y, text.height));
                    } else if source.contains("two") {
                        second = Some(*y);
                    }
                }
            }
            let (first_y, first_height) = first.expect("the first item");
            (
                first_y,
                second.expect("the second item") - (first_y + first_height),
            )
        }

        let (_, tight_gap) = item_positions("- one\n- two\n");
        let (_, loose_gap) = item_positions("- one\n\n- two\n");
        assert!((tight_gap - 4.0).abs() < 0.5, "tight gap={tight_gap}");
        assert!((loose_gap - 16.0).abs() < 0.5, "loose gap={loose_gap}");
    }

    #[test]
    fn rule_after_a_list_keeps_a_collapsed_gap() {
        let source = "- first\n- second\n\n---\n\n## Next\n";
        let document = parse(source);
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        let layout = layout_document(&document, 480.0, &palette(), &assets, "", &mut ts);
        let second = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    y,
                    layout: TextLayout::DWrite(text),
                    ..
                } if op_text(op).contains("second") => Some((*y, text.height)),
                _ => None,
            })
            .expect("the second list item");
        let rule_y = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Line { from, .. } => Some(from.1),
                _ => None,
            })
            .expect("the horizontal rule");
        assert!(
            (rule_y - (second.0 + second.1 + 16.0)).abs() < 0.5,
            "list-to-rule gap should collapse to 16: item={second:?} rule={rule_y}"
        );
    }

    #[test]
    fn wrapped_image_rows_keep_a_vertical_gap() {
        let source = "![a](a.png)\n![b](b.png)\n![c](c.png)\n![d](d.png)\n";
        let document = parse(source);
        let mut assets = AssetStore::default();
        for name in ["a.png", "b.png", "c.png", "d.png"] {
            assets.insert_test_image(AssetStore::image_id(name, "", (0.0, 0.0)), (20.0, 20.0));
        }
        let mut palette = palette();
        palette.paragraph_line_height = palette.base_size * 1.5;
        let layout = layout_document(
            &document,
            70.0,
            &palette,
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let mut rects: Vec<Rect> = layout
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Asset { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        rects.sort_by(|a, b| {
            a.y.partial_cmp(&b.y)
                .unwrap()
                .then(a.x.partial_cmp(&b.x).unwrap())
        });
        assert!(rects.len() >= 3, "{rects:?}");
        let first_row_bottom = rects
            .iter()
            .filter(|rect| (rect.y - rects[0].y).abs() < 0.5)
            .map(|rect| rect.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        let next_row = rects
            .iter()
            .find(|rect| rect.y > rects[0].y + 0.5)
            .expect("a wrapped row");
        assert!(
            next_row.y - first_row_bottom >= IMAGE_GAP - 0.5,
            "wrapped rows touch: {rects:?}"
        );
    }

    #[test]
    fn inline_images_expand_the_text_line() {
        let source = r#"<p align="center">
<img src="https://httpbin.org/image/png" alt="Sample image"/>
</p>

<h1 align="center">
    Windows Community Toolkit
</h1>

before ![alt](https://example.com/pic.png) after

next
"#;
        let document = parse(source);
        let mut palette = palette();
        palette.paragraph_line_height = palette.base_size * 1.5;
        let mut assets = AssetStore::default();
        assets.insert_test_image(
            AssetStore::image_id("https://httpbin.org/image/png", "", (0.0, 0.0)),
            (100.0, 100.0),
        );
        assets.insert_test_image(
            AssetStore::image_id("https://example.com/pic.png", "", (0.0, 0.0)),
            (80.0, 40.0),
        );
        let layout = layout_document(
            &document,
            480.0,
            &palette,
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let text_layouts: Vec<(f32, f32, String)> = layout
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text {
                    y,
                    layout: TextLayout::DWrite(text),
                    ..
                } => Some((*y, text.height, op_text(op))),
                _ => None,
            })
            .collect();
        let banner = text_layouts
            .iter()
            .find(|(_, _, text)| text.is_empty())
            .expect("the banner paragraph");
        let heading = text_layouts
            .iter()
            .find(|(_, _, text)| text.contains("Windows Community Toolkit"))
            .expect("the heading");
        let mixed = text_layouts
            .iter()
            .find(|(_, _, text)| text.contains("before"))
            .expect("the mixed paragraph");
        assert!(
            banner.1 >= 100.0,
            "the image paragraph height must include the image: {banner:?}"
        );
        assert!(
            heading.0 >= 100.0 + 24.0,
            "the heading must start below the image: {banner:?} {heading:?}"
        );
        assert!(
            mixed.1 >= 40.0,
            "an inline image must expand its line: {mixed:?}"
        );
    }
    #[test]
    fn update_document_preserves_only_the_unchanged_prefix() {
        let previous = parse("# First\n\n## Second\n\nthird\n");
        let next = parse("# First\n\n## Changed\n\nthird\n\nfourth\n");
        let mut layout = LazyLayout::estimate(&previous, 420.0, &palette());

        layout.slots[0].measured = true;
        layout.measured.insert(0);
        layout.slots[0].height += 17.0;
        let retained_height = layout.slots[0].height;
        layout.slots[1].measured = true;
        layout.measured.insert(1);

        layout.update_document(&previous, &next, &palette());

        assert_eq!(layout.slots.len(), next.blocks.len());
        assert!(layout.slots[0].measured);
        assert_eq!(layout.slots[0].height, retained_height);
        assert!(!layout.slots[1].measured);
        assert!(!layout.slots[2].measured);
        assert!(!layout.slots[3].measured);
        for (index, slot) in layout.slots.iter().enumerate() {
            assert_eq!(slot.block, index);
            assert!(slot.top.is_finite());
        }
    }
}

#[cfg(test)]
mod streaming_layout_tests {
    use super::*;
    use crate::markdown_view::document::{Align, Block, Document, Inline, ListItem};

    #[test]
    fn preserving_a_prefix_repositions_trailing_anchors() {
        let previous = Document {
            blocks: vec![
                Block::List {
                    ordered: false,
                    start: 1,
                    items: vec![ListItem {
                        task: None,
                        blocks: vec![Block::Paragraph {
                            content: vec![Inline::Text("item".to_string().into())],
                            align: Align::Left,
                            tight: true,
                        }],
                    }],
                },
                Block::Anchor {
                    id: "after-list".to_string(),
                },
            ],
            ..Document::default()
        };
        let mut next = previous.clone();
        next.blocks.push(Block::Heading {
            level: 2,
            content: vec![Inline::Text("heading".to_string().into())],
            align: Align::Left,
        });

        let palette = Palette::light();
        let mut layout = LazyLayout::estimate(&previous, 420.0, &palette);
        let old_anchor_top = layout.slots[1].top;
        layout.update_document_prefix(&next, 2, &palette);

        assert!(layout.slots[1].top > old_anchor_top);
        assert!(
            (layout.slots[2].top - (layout.slots[1].top + layout.slots[1].height)).abs() < 0.01
        );
    }
}
