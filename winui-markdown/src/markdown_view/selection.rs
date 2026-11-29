//! Text selection across the DirectWrite layouts of a `DocumentLayout`.
//!
//! Each `DrawOp::Text` owns one DirectWrite layout and its source string. A selection is two
//! cursor positions `(slot, text-in-slot, UTF-16 index)`, so it can span paragraphs, list
//! items and table cells without flattening the document into a second text buffer. The
//! slot-local identity stays valid when a lazy layout promotes or drops a slot.

use super::layout::{DocumentLayout, DrawOp, INLINE_CODE_PADDING_X, Rect, TextLayout};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SelectionPoint {
    /// Top-level slot and the text op's ordinal within that slot. Keeping this pair
    /// instead of a document-wide ordinal makes a selection survive lazy slot promotion.
    pub slot: usize,
    pub text: usize,
    /// UTF-16 offset within the text op.
    pub index: usize,
}

/// A selected UTF-16 range within one selectable `DrawOp::Text`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionRange {
    pub slot: usize,
    pub text: usize,
    pub start_utf16: u32,
    pub end_utf16: u32,
}

/// Everything the renderer needs for the current selection: highlight geometry and the
/// text ranges whose glyphs must use the system highlight text color.
#[derive(Default)]
pub struct SelectionPaint {
    pub rects: Vec<Rect>,
    pub ranges: Vec<SelectionRange>,
}

pub struct SelectionState {
    pub anchor: Option<SelectionPoint>,
    pub focus: Option<SelectionPoint>,
    pub dragging: bool,
    /// A document-wide selection made by SelectAll. It deliberately has no layout
    /// endpoints: only the visible snapshot needs painting, while Copy uses the parsed
    /// document's text.
    pub select_all: bool,
    /// Whether the selection keeps its highlight. Losing focus hides it, but focus moving
    /// into the context flyout keeps it visible and never clears the selection itself.
    pub visible: bool,
    /// Viewport position where the mouse/touch was pressed, used for the click-vs-drag
    /// threshold. A click leaves the selection inactive so Tapped can open a link.
    pub press: Option<(f32, f32)>,
}

impl Default for SelectionState {
    fn default() -> Self {
        Self {
            anchor: None,
            focus: None,
            dragging: false,
            select_all: false,
            visible: true,
            press: None,
        }
    }
}

/// The parts of [`SelectionState`] that affect painted geometry. `press` and `dragging`
/// change during a click without changing the highlight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionPaintKey {
    anchor: Option<SelectionPoint>,
    focus: Option<SelectionPoint>,
    select_all: bool,
    visible: bool,
}

impl SelectionState {
    pub fn paint_key(&self) -> SelectionPaintKey {
        SelectionPaintKey {
            anchor: self.anchor,
            focus: self.focus,
            select_all: self.select_all,
            visible: self.visible,
        }
    }
}

impl SelectionState {
    pub fn clear(&mut self) {
        self.anchor = None;
        self.focus = None;
        self.dragging = false;
        self.select_all = false;
        self.visible = true;
        self.press = None;
    }

    pub fn is_active(&self) -> bool {
        self.select_all || normalized(self).is_some_and(|(start, end)| start != end)
    }

    /// Whether both endpoints still address the same text after a document update that
    /// reused `blocks` leading top-level blocks. `SelectAll` is document-wide and has no
    /// endpoints, so it is never preserved by this check.
    pub fn endpoints_within(&self, blocks: usize) -> bool {
        !self.select_all
            && match (self.anchor, self.focus) {
                (Some(anchor), Some(focus)) => anchor.slot < blocks && focus.slot < blocks,
                _ => false,
            }
    }
}

fn normalized(state: &SelectionState) -> Option<(SelectionPoint, SelectionPoint)> {
    let anchor = state.anchor?;
    let focus = state.focus?;
    if (anchor.slot, anchor.text, anchor.index) <= (focus.slot, focus.text, focus.index) {
        Some((anchor, focus))
    } else {
        Some((focus, anchor))
    }
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&unit)
}

/// Moves an offset inside a surrogate pair back to the character start.
fn floor_boundary(text: &[u16], index: usize) -> usize {
    let index = index.min(text.len());
    if index > 0
        && index < text.len()
        && is_low_surrogate(text[index])
        && is_high_surrogate(text[index - 1])
    {
        index - 1
    } else {
        index
    }
}

/// Moves an offset inside a surrogate pair forward to the character end.
fn ceil_boundary(text: &[u16], index: usize) -> usize {
    let index = index.min(text.len());
    if index > 0
        && index < text.len()
        && is_low_surrogate(text[index])
        && is_high_surrogate(text[index - 1])
    {
        index + 1
    } else {
        index
    }
}

/// The UTF-16 range one text op contributes to the normalized selection.
fn selected_range(
    text: &[u16],
    key: (usize, usize),
    start: SelectionPoint,
    end: SelectionPoint,
) -> Option<(usize, usize)> {
    if key < (start.slot, start.text) || key > (end.slot, end.text) {
        return None;
    }
    let from = if key == (start.slot, start.text) {
        start.index
    } else {
        0
    };
    let to = if key == (end.slot, end.text) {
        end.index
    } else {
        text.len()
    };
    let from = floor_boundary(text, from);
    let to = ceil_boundary(text, to);
    (from < to).then_some((from, to))
}

/// Maps a document-space point to the closest text position.
pub fn point_at(layout: &DocumentLayout, x: f32, y: f32) -> Option<SelectionPoint> {
    let mut best: Option<(f32, SelectionPoint)> = None;
    for op in &layout.ops {
        let DrawOp::Text {
            layout: text_layout,
            x: op_x,
            y: op_y,
            text,
            slot,
            local_text,
            selectable,
        } = op
        else {
            continue;
        };
        if !selectable {
            continue;
        }
        if text.is_empty() {
            continue;
        }
        let width = match text_layout {
            TextLayout::DWrite(layout) => layout.extent_width(),
            TextLayout::Empty => 1.0,
        };
        let height = text_layout.height().max(1.0);
        let dx = if x < *op_x {
            op_x - x
        } else if x > op_x + width {
            x - (op_x + width)
        } else {
            0.0
        };
        let dy = if y < *op_y {
            op_y - y
        } else if y > op_y + height {
            y - (op_y + height)
        } else {
            0.0
        };
        // Prefer the block under the pointer; the weight keeps a table row's horizontal
        // distance from outweighing the vertical choice.
        let score = dy * 1000.0 + dx;
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score < *best_score)
        {
            let local_x = (x - op_x).clamp(0.0, width);
            let local_y = (y - op_y).clamp(0.0, height);
            let index = match text_layout {
                TextLayout::DWrite(layout) => layout
                    .hit_test(local_x, local_y)
                    .map(|(metrics, trailing)| {
                        let mut index = layout.text_offset(metrics.textPosition).min(text.len());
                        // HitTestPoint lands on the preceding character and reports
                        // `trailing` for the right half of its advance. Without this the
                        // last character of a line can never become the range end.
                        if index > 0
                            && index < text.len()
                            && is_low_surrogate(text[index])
                            && is_high_surrogate(text[index - 1])
                        {
                            // A position inside a surrogate pair is still one character.
                            if trailing {
                                index += 1;
                            } else {
                                index -= 1;
                            }
                        } else if trailing && let Some(&unit) = text.get(index) {
                            index += if is_high_surrogate(unit)
                                && text
                                    .get(index + 1)
                                    .is_some_and(|unit| is_low_surrogate(*unit))
                            {
                                2
                            } else {
                                1
                            };
                        }
                        index
                    })
                    .unwrap_or(0),
                TextLayout::Empty => 0,
            };
            best = Some((
                score,
                SelectionPoint {
                    slot: *slot,
                    text: *local_text,
                    index: index.min(text.len()),
                },
            ));
        }
    }
    best.map(|(_, point)| point)
}

#[cfg(test)]
pub fn select_all(layout: &DocumentLayout) -> Option<(SelectionPoint, SelectionPoint)> {
    let mut first = None;
    let mut last = None;
    for op in &layout.ops {
        let DrawOp::Text {
            text,
            slot,
            local_text,
            selectable,
            ..
        } = op
        else {
            continue;
        };
        if !selectable || text.is_empty() {
            continue;
        }
        first.get_or_insert(SelectionPoint {
            slot: *slot,
            text: *local_text,
            index: 0,
        });
        last = Some(SelectionPoint {
            slot: *slot,
            text: *local_text,
            index: text.len(),
        });
    }
    Some((first?, last?))
}

/// Splits a selection rectangle around the horizontal space reserved for inline-code
/// padding, so the chip's 4 DIP margins are not painted with the selection colour.
fn split_around_pads(rect: Rect, pads: &[Rect]) -> Vec<Rect> {
    let mut rects = vec![rect];
    for pad in pads {
        let mut next = Vec::with_capacity(rects.len() + 1);
        for rect in rects {
            if pad.y + pad.height <= rect.y
                || pad.y >= rect.y + rect.height
                || pad.x + pad.width <= rect.x
                || pad.x >= rect.x + rect.width
            {
                next.push(rect);
                continue;
            }
            if pad.x > rect.x {
                next.push(Rect {
                    x: rect.x,
                    y: rect.y,
                    width: pad.x - rect.x,
                    height: rect.height,
                });
            }
            let pad_right = pad.x + pad.width;
            let rect_right = rect.x + rect.width;
            if pad_right < rect_right {
                next.push(Rect {
                    x: pad_right,
                    y: rect.y,
                    width: rect_right - pad_right,
                    height: rect.height,
                });
            }
        }
        rects = next;
    }
    rects
}

/// Highlight rectangles for a UTF-16 range of one text layout. Inline images carry their
/// bottom margin in the DirectWrite box; when the range metric is exactly the image's own
/// box, trim that margin so the highlight stops at the badge. Metrics that also cover
/// text keep their full line height.
fn push_selection_rects(
    paint: &mut SelectionPaint,
    text_layout: &super::dwrite_text::Text,
    x: f32,
    y: f32,
    start_utf16: u32,
    end_utf16: u32,
) {
    if end_utf16 <= start_utf16 {
        return;
    }
    let selected_assets: Vec<(f32, f32, f32, f32, f32)> = text_layout
        .assets
        .iter()
        .filter(|asset| asset.start_utf16 >= start_utf16 && asset.start_utf16 < end_utf16)
        .flat_map(|asset| {
            text_layout
                .hit_test_range(asset.start_utf16, 1)
                .into_iter()
                .map(move |metrics| {
                    (
                        metrics.left,
                        metrics.top,
                        metrics.width,
                        metrics.height,
                        asset.margin_bottom,
                    )
                })
        })
        .collect();
    // The chip reserves 4 DIP on each side of the glyphs; keep that space out of the
    // painted selection just like the chip itself is not part of the text.
    let pads: Vec<Rect> = text_layout
        .ranges
        .iter()
        .filter(|range| range.background.is_some())
        .flat_map(|range| {
            let metrics = text_layout.hit_test_range(range.start_utf16, range.len_utf16);
            let mut pads = Vec::new();
            if let Some(first) = metrics.first() {
                pads.push(Rect {
                    x: x + first.left - INLINE_CODE_PADDING_X,
                    y: y + first.top,
                    width: INLINE_CODE_PADDING_X,
                    height: first.height,
                });
            }
            if let Some(last) = metrics.last() {
                pads.push(Rect {
                    x: x + last.left + last.width,
                    y: y + last.top,
                    width: INLINE_CODE_PADDING_X,
                    height: last.height,
                });
            }
            pads
        })
        .collect();
    for metrics in text_layout.hit_test_range(start_utf16, end_utf16 - start_utf16) {
        let margin = selected_assets
            .iter()
            .filter(|(left, top, width, height, _)| {
                (metrics.left - left).abs() < 0.5
                    && (metrics.top - top).abs() < 0.5
                    && (metrics.width - width).abs() < 0.5
                    && (metrics.height - height).abs() < 0.5
            })
            .map(|(_, _, _, _, margin)| *margin)
            .fold(0.0, f32::max);
        let rect = Rect {
            x: x + metrics.left,
            y: y + metrics.top,
            width: metrics.width,
            height: (metrics.height - margin).max(1.0),
        };
        paint.rects.extend(split_around_pads(rect, &pads));
    }
}

pub fn paint(layout: &DocumentLayout, state: &SelectionState) -> SelectionPaint {
    let mut paint = SelectionPaint::default();
    if !state.visible {
        return paint;
    }
    if state.select_all {
        for op in &layout.ops {
            let DrawOp::Text {
                layout: TextLayout::DWrite(text_layout),
                x,
                y,
                text,
                slot,
                local_text,
                selectable: true,
                ..
            } = op
            else {
                continue;
            };
            let (start, end) = text_layout.selection_range(0, text.len());
            if end == 0 {
                continue;
            }
            paint.ranges.push(SelectionRange {
                slot: *slot,
                text: *local_text,
                start_utf16: start,
                end_utf16: end,
            });
            push_selection_rects(&mut paint, text_layout, *x, *y, start, end);
        }
        return paint;
    }
    let Some((start, end)) = normalized(state) else {
        return paint;
    };
    if start == end {
        return paint;
    }
    for op in &layout.ops {
        let DrawOp::Text {
            layout: text_layout,
            x,
            y,
            text,
            slot,
            local_text,
            selectable,
        } = op
        else {
            continue;
        };
        if !selectable {
            continue;
        }
        let key = (*slot, *local_text);
        let Some((from, to)) = selected_range(text, key, start, end) else {
            continue;
        };
        match text_layout {
            TextLayout::DWrite(text_layout) => {
                let (start, end) = text_layout.selection_range(from, to);
                if end > start {
                    paint.ranges.push(SelectionRange {
                        slot: *slot,
                        text: *local_text,
                        start_utf16: start,
                        end_utf16: end,
                    });
                }
                push_selection_rects(&mut paint, text_layout, *x, *y, start, end);
            }
            TextLayout::Empty => {}
        }
    }
    paint
}

#[cfg(test)]
pub fn geometry(layout: &DocumentLayout, state: &SelectionState) -> Vec<Rect> {
    paint(layout, state).rects
}

/// A selectable text op's position in the flattened document text. `flat_start..flat_end`
/// uses the same text and separators as [`selected_wide`], so it is also the text a UIA
/// client sees.
#[derive(Clone, Debug)]
pub(crate) struct FlatSpan {
    pub slot: usize,
    pub local_text: usize,
    pub local_len: usize,
    pub flat_start: usize,
    pub flat_end: usize,
    pub top: f32,
    pub height: f32,
}

#[derive(Default)]
pub(crate) struct FlatLayout {
    pub text: Vec<u16>,
    pub spans: Vec<FlatSpan>,
}

/// Flattens the selectable text ops into document text plus the span table used by the
/// automation peer to map text offsets to laid-out ops and back.
pub(crate) fn flat_layout(layout: &DocumentLayout) -> FlatLayout {
    let mut result = FlatLayout::default();
    let newline = u16::from(b'\n');
    for op in &layout.ops {
        let DrawOp::Text {
            text,
            layout: text_layout,
            slot,
            local_text,
            selectable,
            y,
            ..
        } = op
        else {
            continue;
        };
        if !selectable {
            continue;
        }
        let piece = selection_piece(text, text_layout, 0, text.len());
        if piece.is_empty() {
            continue;
        }
        if !result.text.is_empty()
            && result.text.last() != Some(&newline)
            && piece.first() != Some(&newline)
        {
            result.text.push(newline);
        }
        let flat_start = result.text.len();
        result.text.extend_from_slice(&piece);
        result.spans.push(FlatSpan {
            slot: *slot,
            local_text: *local_text,
            local_len: text.len(),
            flat_start,
            flat_end: result.text.len(),
            top: *y,
            height: text_layout.height(),
        });
    }
    result
}

/// Maps a selection point to its offset in the flattened text.
pub(crate) fn flat_offset(map: &FlatLayout, point: SelectionPoint) -> Option<usize> {
    let span = map
        .spans
        .iter()
        .find(|span| span.slot == point.slot && span.local_text == point.text)?;
    Some(span.flat_start + point.index.min(span.local_len))
}

/// Maps a flattened text offset to a selection point.
pub(crate) fn point_at_flat_offset(map: &FlatLayout, offset: usize) -> Option<SelectionPoint> {
    let span = map
        .spans
        .iter()
        .find(|span| span.flat_start <= offset && offset <= span.flat_end)
        .or_else(|| map.spans.iter().find(|span| span.flat_start >= offset))?;
    Some(SelectionPoint {
        slot: span.slot,
        text: span.local_text,
        index: offset.saturating_sub(span.flat_start).min(span.local_len),
    })
}

pub fn selected_wide(layout: &DocumentLayout, state: &SelectionState) -> Vec<u16> {
    let Some((start, end)) = normalized(state) else {
        return Vec::new();
    };
    if start == end {
        return Vec::new();
    }
    let mut result = Vec::new();
    let newline = u16::from(b'\n');
    for op in &layout.ops {
        let DrawOp::Text {
            text,
            layout: text_layout,
            slot,
            local_text,
            selectable,
            ..
        } = op
        else {
            continue;
        };
        if !selectable {
            continue;
        }
        let key = (*slot, *local_text);
        let Some((from, to)) = selected_range(text, key, start, end) else {
            continue;
        };
        let piece = selection_piece(text, text_layout, from, to);
        if piece.is_empty() {
            continue;
        }
        // Code blocks are emitted as several text ops that concatenate to the exact source.
        // Only insert the block separator when neither side already carries the newline.
        if !result.is_empty() && result.last() != Some(&newline) && piece.first() != Some(&newline)
        {
            result.push(newline);
        }
        result.extend_from_slice(&piece);
    }
    result
}

/// A selected slice with math placeholders replaced by their TeX source.
fn selection_piece(text: &[u16], text_layout: &TextLayout, from: usize, to: usize) -> Vec<u16> {
    let mut replacements: Vec<(usize, Arc<str>)> = match text_layout {
        TextLayout::DWrite(layout) => layout
            .assets
            .iter()
            .filter_map(|asset| {
                let index = asset.source_index as usize;
                if index < from || index >= to {
                    return None;
                }
                asset
                    .copy_text
                    .as_ref()
                    .map(|source| (index, Arc::clone(source)))
            })
            .collect(),
        TextLayout::Empty => Vec::new(),
    };
    if replacements.is_empty() {
        return text[from..to].to_vec();
    }
    replacements.sort_by_key(|(index, _)| *index);

    let mut piece = Vec::with_capacity(to - from);
    let mut cursor = from;
    for (index, source) in replacements {
        if index < cursor || index >= to || text.get(index) != Some(&0xFFFC) {
            continue;
        }
        piece.extend_from_slice(&text[cursor..index]);
        piece.extend(source.encode_utf16());
        cursor = index + 1;
    }
    piece.extend_from_slice(&text[cursor..to]);
    piece
}

#[cfg(test)]
pub fn selected_text(layout: &DocumentLayout, state: &SelectionState) -> String {
    String::from_utf16_lossy(&selected_wide(layout, state))
}

/// Whether [`selected_wide`] would be non-empty, without building the text. The control
/// no longer needs this for `CanCopy` (lazy selections may have unmeasured slots), but
/// the geometry tests use it.
#[cfg(test)]
pub fn has_selected_text(layout: &DocumentLayout, state: &SelectionState) -> bool {
    let Some((start, end)) = normalized(state) else {
        return false;
    };
    if start == end {
        return false;
    }
    layout.ops.iter().any(|op| {
        let DrawOp::Text {
            text,
            slot,
            local_text,
            selectable,
            ..
        } = op
        else {
            return false;
        };
        *selectable
            && selected_range(text, (*slot, *local_text), start, end)
                .is_some_and(|(from, to)| from < to)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown_view::assets::AssetStore;
    use crate::markdown_view::document::parse;
    use crate::markdown_view::layout::{TextSystem, layout_document};
    use crate::markdown_view::theme::Palette;

    fn document_layout(text: &str) -> DocumentLayout {
        let document = parse(text);
        let mut ts = TextSystem::default();
        let assets = AssetStore::default();
        layout_document(&document, 400.0, &Palette::light(), &assets, "", &mut ts)
    }

    fn op_text(op: &DrawOp) -> String {
        match op {
            DrawOp::Text { text, .. } => String::from_utf16_lossy(text),
            _ => String::new(),
        }
    }

    #[test]
    fn endpoints_within_requires_both_points_in_the_reused_prefix() {
        let state = SelectionState {
            anchor: Some(SelectionPoint {
                slot: 0,
                text: 0,
                index: 0,
            }),
            focus: Some(SelectionPoint {
                slot: 1,
                text: 0,
                index: 1,
            }),
            ..SelectionState::default()
        };
        assert!(state.endpoints_within(2));
        // The focus slot is the first replaced block.
        assert!(!state.endpoints_within(1));

        let all = SelectionState {
            select_all: true,
            ..state
        };
        assert!(!all.endpoints_within(2));

        let cleared = SelectionState {
            anchor: state.anchor,
            ..SelectionState::default()
        };
        assert!(
            !cleared.endpoints_within(2),
            "a missing endpoint is invalid"
        );
    }

    #[test]
    fn a_centered_heading_can_start_a_selection() {
        let layout = document_layout(
            "<h1 align=\"center\">\n    WinUI\n</h1>\n\nWinUI is a user interface layer.\n",
        );
        let (op_x, op_y, extent, text_width, height) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    layout: TextLayout::DWrite(text_layout),
                    x,
                    y,
                    ..
                } if op_text(op).trim() == "WinUI" => Some((
                    *x,
                    *y,
                    text_layout.extent_width(),
                    text_layout.width,
                    text_layout.height,
                )),
                _ => None,
            })
            .expect("the centred heading");
        // The directive centres the glyphs inside the layout; a press must use that same
        // extent, not the glyphs' own width.
        let glyph_left = op_x + (extent - text_width) * 0.5;
        let start = point_at(&layout, glyph_left - 4.0, op_y + height * 0.5).expect("start");
        let end =
            point_at(&layout, glyph_left + text_width + 4.0, op_y + height * 0.5).expect("end");
        let state = SelectionState {
            anchor: Some(start),
            focus: Some(end),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        assert_eq!(selected_text(&layout, &state), "WinUI");
    }

    #[test]
    fn a_single_line_document_can_be_selected() {
        let layout = document_layout("hello");
        let (x, y, width, height) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    layout: TextLayout::DWrite(text_layout),
                    x,
                    y,
                    ..
                } => Some((*x, *y, text_layout.width, text_layout.height)),
                _ => None,
            })
            .expect("text");
        let start = point_at(&layout, x + 1.0, y + height * 0.5).expect("start");
        let end = point_at(&layout, x + width + 5.0, y + height * 0.5).expect("end");
        let state = SelectionState {
            anchor: Some(start),
            focus: Some(end),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        assert_eq!(selected_text(&layout, &state), "hello");
        assert!(!geometry(&layout, &state).is_empty());
    }

    #[test]
    fn point_after_the_last_glyph_selects_the_last_character() {
        let layout = document_layout("abc\n");
        let (x, y, width, text) = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    layout: TextLayout::DWrite(text_layout),
                    x,
                    y,
                    text,
                    ..
                } => Some((*x, *y, text_layout.width, &**text)),
                _ => None,
            })
            .expect("paragraph text");
        let point = point_at(&layout, x + width + 10.0, y + 2.0).expect("a text position");
        assert_eq!(point.index, text.len(), "{point:?} text={text:?}");
        let state = SelectionState {
            anchor: Some(SelectionPoint {
                slot: point.slot,
                text: point.text,
                index: 0,
            }),
            focus: Some(point),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        assert_eq!(
            selected_text(&layout, &state),
            String::from_utf16_lossy(text)
        );
    }

    #[test]
    fn paint_reports_utf16_ranges_for_selected_text() {
        let layout = document_layout(
            "hello world
",
        );
        let state = SelectionState {
            anchor: Some(SelectionPoint {
                slot: 0,
                text: 0,
                index: 1,
            }),
            focus: Some(SelectionPoint {
                slot: 0,
                text: 0,
                index: 4,
            }),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        let paint = paint(&layout, &state);
        assert_eq!(paint.ranges.len(), 1);
        let range = paint.ranges[0];
        assert_eq!((range.text, range.start_utf16, range.end_utf16), (0, 1, 4));
        assert!(!paint.rects.is_empty());
    }

    #[test]
    fn hiding_the_selection_keeps_its_data() {
        let layout = document_layout(
            "hello world
",
        );
        let visible = SelectionState {
            select_all: true,
            ..SelectionState::default()
        };
        let visible_key = visible.paint_key();
        assert!(!paint(&layout, &visible).rects.is_empty());

        let hidden = SelectionState {
            select_all: true,
            visible: false,
            ..SelectionState::default()
        };
        assert!(hidden.is_active());
        assert_ne!(visible_key, hidden.paint_key());
        let hidden_paint = paint(&layout, &hidden);
        assert!(hidden_paint.rects.is_empty());
        assert!(hidden_paint.ranges.is_empty());
    }

    #[test]
    fn paint_handles_surrogate_pairs() {
        let layout = document_layout(
            "a😀b
",
        );
        let state = SelectionState {
            anchor: Some(SelectionPoint {
                slot: 0,
                text: 0,
                index: 1,
            }),
            focus: Some(SelectionPoint {
                slot: 0,
                text: 0,
                // UTF-16: "a" is one unit and the emoji is a surrogate pair.
                index: 3,
            }),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        let paint = paint(&layout, &state);
        assert_eq!(paint.ranges.len(), 1);
        let range = paint.ranges[0];
        assert_eq!((range.start_utf16, range.end_utf16), (1, 3));
    }

    #[test]
    fn selection_points_inside_a_surrogate_pair_snap_to_the_character() {
        let layout = document_layout("a😀b\n");
        let state = SelectionState {
            anchor: Some(SelectionPoint {
                slot: 0,
                text: 0,
                // The low surrogate: an offset that is not a character boundary.
                index: 2,
            }),
            focus: Some(SelectionPoint {
                slot: 0,
                text: 0,
                index: 3,
            }),
            ..SelectionState::default()
        };
        assert_eq!(selected_text(&layout, &state), "😀");
        assert_eq!(
            selected_wide(&layout, &state),
            "😀".encode_utf16().collect::<Vec<_>>()
        );
        let range = paint(&layout, &state).ranges[0];
        assert_eq!((range.start_utf16, range.end_utf16), (1, 3));
    }

    #[test]
    fn selection_does_not_paint_the_image_margin() {
        let document = parse("before ![a](a.png) after\n");
        let mut assets = AssetStore::default();
        assets.insert_test_image(AssetStore::image_id("a.png", "", (0.0, 0.0)), (20.0, 20.0));
        let layout = layout_document(
            &document,
            400.0,
            &Palette::light(),
            &assets,
            "",
            &mut TextSystem::default(),
        );
        let (start, end) = select_all(&layout).expect("selectable range");
        let state = SelectionState {
            anchor: Some(start),
            focus: Some(end),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        let paint = paint(&layout, &state);
        assert!(!paint.rects.is_empty());
        // Only the image's own metric loses its bottom margin; text on the same line
        // keeps the full highlight height.
        let image_rects: Vec<_> = paint
            .rects
            .iter()
            .filter(|rect| (rect.width - 20.0).abs() < 0.5)
            .collect();
        assert!(!image_rects.is_empty(), "{:?}", paint.rects);
        for rect in image_rects {
            assert!(
                rect.height <= 20.5,
                "the image's bottom margin was painted: {rect:?}"
            );
        }
    }

    #[test]
    fn has_selected_text_matches_the_materialized_text() {
        let layout = document_layout("First paragraph.\n\nSecond paragraph.\n");
        let (first, last) = select_all(&layout).expect("selectable range");
        let state = SelectionState {
            anchor: Some(first),
            focus: Some(last),
            ..SelectionState::default()
        };
        assert_eq!(
            has_selected_text(&layout, &state),
            !selected_text(&layout, &state).is_empty()
        );

        let empty = SelectionState {
            anchor: Some(first),
            focus: Some(first),
            ..SelectionState::default()
        };
        assert_eq!(
            has_selected_text(&layout, &empty),
            !selected_text(&layout, &empty).is_empty()
        );
    }

    #[test]
    fn selects_across_paragraphs() {
        let layout = document_layout("First paragraph.\n\nSecond paragraph.\n");
        let state = SelectionState {
            anchor: Some(point_at(&layout, 2.0, 2.0).unwrap()),
            focus: Some(point_at(&layout, 80.0, 40.0).unwrap()),
            ..SelectionState::default()
        };
        let text = selected_text(&layout, &state);
        assert!(text.contains("First"), "{text}");
        assert!(text.contains("Second"), "{text}");
        assert!(!geometry(&layout, &state).is_empty());
        let paint = paint(&layout, &state);
        assert!(paint.ranges.iter().any(|range| range.slot == 0));
        assert!(paint.ranges.iter().any(|range| range.slot == 1));
    }

    #[test]
    fn list_markers_are_not_selected_or_copied() {
        let layout = document_layout(
            "- first
- second
",
        );
        let (start, end) = select_all(&layout).unwrap();
        let state = SelectionState {
            anchor: Some(start),
            focus: Some(end),
            ..SelectionState::default()
        };
        let text = selected_text(&layout, &state);
        assert!(text.contains("first"), "{text}");
        assert!(!text.contains('•'), "{text}");
    }

    #[test]
    fn document_text_matches_a_full_layout_selection() {
        let source = "# Title\n\nA **bold** paragraph with [a link](https://example.com).\n\n\
             - first\n- second\n\n> a quote\n\n```rust\nfn main() {}\n```\n\n\
             | a | b |\n| - | - |\n| 1 | 2 |\n";
        let document = parse(source);
        let layout = document_layout(source);
        let (first, last) = select_all(&layout).unwrap();
        let state = SelectionState {
            anchor: Some(first),
            focus: Some(last),
            ..SelectionState::default()
        };
        assert_eq!(document.rendered_text(), selected_text(&layout, &state));
    }

    #[test]
    fn flat_layout_matches_the_document_and_roundtrips_offsets() {
        let source = "# Title\n\nA **bold** paragraph with $x^2$ math.\n\n\
             - first\n- second\n\n```rust\nfn main() {}\n```\n";
        let document = parse(source);
        let layout = document_layout(source);
        let map = flat_layout(&layout);
        assert_eq!(
            String::from_utf16_lossy(&map.text),
            document.rendered_text()
        );
        let (first, last) = select_all(&layout).expect("selectable");
        assert_eq!(flat_offset(&map, first), Some(0));
        assert_eq!(flat_offset(&map, last), Some(map.text.len()));
        let point = point_at_flat_offset(&map, 7).expect("offset inside the document");
        assert_eq!(flat_offset(&map, point), Some(7));
    }

    #[test]
    fn a_chunked_code_block_copies_back_to_its_source() {
        let code = (0..130)
            .map(|line| format!("let value_{line} = {line};"))
            .collect::<Vec<_>>()
            .join("\n");
        let layout = document_layout(&format!("```rust\n{code}\n```\n"));
        let (first, last) = select_all(&layout).unwrap();
        let state = SelectionState {
            anchor: Some(first),
            focus: Some(last),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        assert_eq!(selected_text(&layout, &state), code);
    }

    #[test]
    fn select_all_covers_the_document() {
        let layout = document_layout("# Heading\n\nBody.\n");
        let (first, last) = select_all(&layout).unwrap();
        let state = SelectionState {
            anchor: Some(first),
            focus: Some(last),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        let text = selected_text(&layout, &state);
        assert!(text.contains("Heading"), "{text}");
        assert!(text.contains("Body"), "{text}");
    }

    #[test]
    fn math_placeholders_are_selectable_and_copy_tex() {
        let document = parse("before $E=mc^2$ after\n\n$$\n\\int_0^1 x\\,dx\n$$\n");
        let palette = Palette::light();
        let mut assets = AssetStore::default();
        let inline_tex = "E=mc^2";
        let block_tex = "\\int_0^1 x\\,dx";
        assets.insert_test_math(
            inline_tex,
            crate::math::font_size(palette.base_size, false),
            palette.text,
            false,
        );
        assets.insert_test_math(
            block_tex,
            crate::math::font_size(palette.base_size, true),
            palette.text,
            true,
        );
        let layout = layout_document(
            &document,
            400.0,
            &palette,
            &assets,
            "",
            &mut TextSystem::default(),
        );

        let mut copied = Vec::new();
        for op in &layout.ops {
            let DrawOp::Text {
                text,
                slot,
                local_text,
                ..
            } = op
            else {
                continue;
            };
            for (index, unit) in text.iter().enumerate() {
                if *unit != 0xFFFC {
                    continue;
                }
                let point = |index| SelectionPoint {
                    slot: *slot,
                    text: *local_text,
                    index,
                };
                let state = SelectionState {
                    anchor: Some(point(index)),
                    focus: Some(point(index + 1)),
                    ..SelectionState::default()
                };
                let selected = selected_text(&layout, &state);
                assert!(
                    selected == inline_tex || selected == block_tex,
                    "{selected:?}"
                );
                assert!(!geometry(&layout, &state).is_empty());
                copied.push(selected);
            }
        }
        assert_eq!(copied.len(), 2, "{copied:?}");

        let block = layout
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text {
                    text,
                    layout: TextLayout::DWrite(layout),
                    x,
                    y,
                    ..
                } if text.as_slice() == [0xFFFC] => Some((*x, *y, layout.width, layout.height)),
                _ => None,
            })
            .expect("display math text op");
        assert!(point_at(&layout, block.0 + block.2 * 0.5, block.1 + block.3 * 0.5).is_some());

        let (first, last) = select_all(&layout).expect("selectable range");
        let state = SelectionState {
            anchor: Some(first),
            focus: Some(last),
            ..SelectionState::default()
        };
        let all = selected_text(&layout, &state);
        assert!(all.contains(inline_tex), "{all:?}");
        assert!(all.contains(block_tex), "{all:?}");
        assert_eq!(all, document.rendered_text());
    }

    #[test]
    fn selecting_inline_code_does_not_highlight_its_padding() {
        let layout = document_layout("`code`\n");
        let (first, last) = select_all(&layout).expect("selectable");
        let state = SelectionState {
            anchor: Some(first),
            focus: Some(last),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        let paint = paint(&layout, &state);
        assert_eq!(paint.ranges.len(), 1);
        let range = paint.ranges[0];
        assert_eq!(range.end_utf16 - range.start_utf16, 4, "{range:?}");
        let metric = layout
            .ops
            .iter()
            .find_map(|op| {
                let DrawOp::Text {
                    layout: TextLayout::DWrite(text),
                    ..
                } = op
                else {
                    return None;
                };
                let code = text
                    .ranges
                    .iter()
                    .find(|range| range.background.is_some())?;
                text.hit_test_range(code.start_utf16, code.len_utf16)
                    .into_iter()
                    .next()
            })
            .expect("the code glyphs");
        assert_eq!(paint.rects.len(), 1);
        assert!(
            (paint.rects[0].width - metric.width).abs() < 0.01,
            "{:?}",
            paint.rects
        );
    }

    #[test]
    fn selecting_across_inline_code_leaves_its_padding_unpainted() {
        let layout = document_layout("a `code` b\n");
        let (first, last) = select_all(&layout).expect("selectable");
        let state = SelectionState {
            anchor: Some(first),
            focus: Some(last),
            dragging: false,
            select_all: false,
            press: None,
            visible: true,
        };
        let paint = paint(&layout, &state);
        let pads = layout
            .ops
            .iter()
            .find_map(|op| {
                let DrawOp::Text {
                    layout: TextLayout::DWrite(text),
                    x,
                    y,
                    ..
                } = op
                else {
                    return None;
                };
                let range = text
                    .ranges
                    .iter()
                    .find(|range| range.background.is_some())?;
                let metrics = text.hit_test_range(range.start_utf16, range.len_utf16);
                let first = metrics.first()?;
                let last = metrics.last()?;
                Some([
                    Rect {
                        x: x + first.left - INLINE_CODE_PADDING_X,
                        y: y + first.top,
                        width: INLINE_CODE_PADDING_X,
                        height: first.height,
                    },
                    Rect {
                        x: x + last.left + last.width,
                        y: y + last.top,
                        width: INLINE_CODE_PADDING_X,
                        height: last.height,
                    },
                ])
            })
            .expect("the inline-code pads");
        for rect in &paint.rects {
            for pad in &pads {
                let overlaps = rect.x < pad.right()
                    && rect.right() > pad.x
                    && rect.y < pad.y + pad.height
                    && rect.y + rect.height > pad.y;
                assert!(!overlaps, "{rect:?} paints over {pad:?}");
            }
        }
        assert!(paint.rects.len() >= 3, "{:?}", paint.rects);
    }
}
