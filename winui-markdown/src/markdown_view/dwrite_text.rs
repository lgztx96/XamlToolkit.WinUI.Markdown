//! DirectWrite text layout for MarkdownView.
//!
//! Text and inline assets use `IDWriteTextLayout`; SVG/formula bitmaps still come from
//! the existing resvg pipeline.

use super::theme::Rgba;
use crate::bindings::Windows::Win32::{
    DWRITE_BREAK_CONDITION, DWRITE_BREAK_CONDITION_CAN_BREAK, DWRITE_BREAK_CONDITION_MAY_NOT_BREAK,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG,
    DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_ALTERNATES, DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_LIGATURES,
    DWRITE_FONT_FEATURE_TAG_STANDARD_LIGATURES, DWRITE_FONT_FEATURE_TAG_SUBSCRIPT,
    DWRITE_FONT_FEATURE_TAG_SUPERSCRIPT, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_HIT_TEST_METRICS, DWRITE_INLINE_OBJECT_METRICS,
    DWRITE_LINE_METRICS, DWRITE_LINE_SPACING_METHOD_DEFAULT, DWRITE_LINE_SPACING_METHOD_UNIFORM,
    DWRITE_OVERHANG_METRICS, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE,
    DWRITE_WORD_WRAPPING_CHARACTER, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteFontCollection, IDWriteInlineObject, IDWriteInlineObject_Impl, IDWriteTextFormat,
    IDWriteTextLayout, IDWriteTextRenderer, IDWriteTypography,
};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use windows_core::{BOOL, HSTRING, Interface, Ref, implement};

#[derive(Clone, Debug)]
pub(crate) struct Span {
    pub start: usize,
    pub end: usize,
    pub family: HSTRING,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub color: Rgba,
    pub background: Option<Rgba>,
    pub highlight: Option<Rgba>,
    pub link: Option<Arc<str>>,
    pub underline: bool,
    pub strike: bool,
    pub script: Option<Script>,
    pub ligatures: bool,
}

pub(crate) struct System {
    factory: IDWriteFactory,
    fonts: Option<IDWriteFontCollection>,
    resolved: RefCell<HashMap<HSTRING, HSTRING>>,
    available: RefCell<HashMap<HSTRING, bool>>,
    /// Immutable formats shared by typography.
    formats: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
    typographies: RefCell<HashMap<Vec<(DWRITE_FONT_FEATURE_TAG, u32)>, IDWriteTypography>>,
    inline_objects: RefCell<HashMap<InlineKey, IDWriteInlineObject>>,
    default_family: HSTRING,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct InlineKey {
    width: u32,
    height: u32,
    baseline: u32,
    break_before: DWRITE_BREAK_CONDITION,
    break_after: DWRITE_BREAK_CONDITION,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct FormatKey {
    family: HSTRING,
    size: u32,
    weight: u16,
    italic: bool,
    alignment: DWRITE_TEXT_ALIGNMENT,
    break_words: bool,
    line_height: u32,
    uniform_lines: bool,
}

impl System {
    pub(crate) fn new() -> Result<Self, String> {
        let mut raw = core::ptr::null_mut();
        unsafe {
            DWriteCreateFactory(
                DWRITE_FACTORY_TYPE_SHARED,
                &<IDWriteFactory as Interface>::IID,
                &mut raw,
            )
        }
        .ok()
        .map_err(|error| format!("cannot create DirectWrite factory: {error:?}"))?;
        let factory = unsafe { <IDWriteFactory as Interface>::from_raw(raw) };
        let mut fonts = None;
        let _ = unsafe { factory.GetSystemFontCollection(&mut fonts, false) };
        Ok(Self {
            factory,
            fonts,
            resolved: RefCell::new(HashMap::new()),
            available: RefCell::new(HashMap::new()),
            formats: RefCell::new(HashMap::new()),
            typographies: RefCell::new(HashMap::new()),
            inline_objects: RefCell::new(HashMap::new()),
            default_family: HSTRING::clone(windows_core::h!("Segoe UI")),
        })
    }

    /// Resolves a comma-separated fallback list to one installed family.
    pub(crate) fn resolve_family(&self, list: &HSTRING) -> HSTRING {
        if let Some(found) = self.resolved.borrow().get(list) {
            return found.clone();
        }
        let units: &[u16] = list;
        if trim_whitespace(units).is_empty() {
            return self.default_family.clone();
        }

        let mut first = None;
        let mut chosen = None;
        for candidate in units.split(|unit| *unit == u16::from(b',')) {
            let candidate = trim_family_candidate(candidate);
            if candidate.is_empty() {
                continue;
            }
            let candidate = HSTRING::from_wide(candidate);
            if first.is_none() {
                first = Some(candidate.clone());
            }
            if self.has_family(&candidate) {
                chosen = Some(candidate);
                break;
            }
        }

        let chosen = chosen
            .or(first)
            .unwrap_or_else(|| self.default_family.clone());
        self.resolved
            .borrow_mut()
            .insert(list.clone(), chosen.clone());
        chosen
    }

    fn text_format(&self, key: FormatKey) -> Result<IDWriteTextFormat, String> {
        if let Some(format) = self.formats.borrow().get(&key) {
            return Ok(format.clone());
        }
        let FormatKey {
            family,
            size,
            weight,
            italic,
            alignment,
            break_words,
            line_height,
            uniform_lines,
        } = &key;
        let format: IDWriteTextFormat = unsafe {
            self.factory.CreateTextFormat(
                family.as_ptr(),
                None::<&IDWriteFontCollection>,
                i32::from(*weight),
                if *italic {
                    DWRITE_FONT_STYLE_ITALIC
                } else {
                    DWRITE_FONT_STYLE_NORMAL
                },
                DWRITE_FONT_STRETCH_NORMAL,
                f32::from_bits(*size),
                windows_core::w!("en-us").0,
            )
        }
        .map_err(|error| format!("cannot create text format: {error:?}"))?;
        unsafe {
            let _ = format.SetTextAlignment(*alignment);
            let _ = format.SetWordWrapping(if *break_words {
                DWRITE_WORD_WRAPPING_CHARACTER
            } else {
                DWRITE_WORD_WRAPPING_WRAP
            });
            if *uniform_lines {
                let height = f32::from_bits(*line_height);
                let _ =
                    format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, height, height * 0.8);
            } else {
                let _ = format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_DEFAULT, 0.0, 0.0);
            }
        }
        self.formats.borrow_mut().insert(key, format.clone());
        Ok(format)
    }

    fn inline_object(&self, key: InlineKey) -> IDWriteInlineObject {
        if let Some(object) = self.inline_objects.borrow().get(&key) {
            return object.clone();
        }
        let object: IDWriteInlineObject = InlineAsset {
            width: f32::from_bits(key.width),
            height: f32::from_bits(key.height),
            baseline: f32::from_bits(key.baseline),
            break_before: key.break_before,
            break_after: key.break_after,
        }
        .into();
        let mut cache = self.inline_objects.borrow_mut();
        if cache.len() >= 256 {
            // Responsive images can produce many widths; keep the cache bounded.
            cache.clear();
        }
        cache.insert(key, object.clone());
        object
    }

    fn has_family(&self, name: &HSTRING) -> bool {
        if let Some(&available) = self.available.borrow().get(name) {
            return available;
        }
        let available = self.fonts.as_ref().is_some_and(|fonts| {
            let mut index = 0u32;
            let mut exists = BOOL(0);
            let result = unsafe { fonts.FindFamilyName(name.as_ptr(), &mut index, &mut exists) };
            result.is_ok() && exists.as_bool()
        });
        self.available.borrow_mut().insert(name.clone(), available);
        available
    }
}

#[derive(Clone)]
pub(crate) struct Text {
    pub layout: IDWriteTextLayout,
    pub width: f32,
    pub height: f32,
    /// Source offsets of placeholders inserted by this module (images and pads). Math
    /// placeholders are already present in the source text and do not shift offsets.
    object_text_offsets: Vec<u32>,
    /// Layout starts of the inserted placeholders above, for layout-to-source mapping.
    object_layout_starts: Vec<u32>,
    pub ranges: Vec<Range>,
    pub assets: Vec<Asset>,
    /// Layout positions of inline-code pads, which selection must skip.
    pad_offsets: Vec<u32>,
    pub style_epoch: Cell<u64>,
    /// Selection revision whose highlight foreground was last applied to this layout.
    pub selection_epoch: Cell<u64>,
    /// Whether any range currently carries the selection foreground. Layouts that never
    /// did can skip a selection change entirely.
    pub has_selection: Cell<bool>,
    pub has_links: bool,
    /// `IDWriteTextLayout::SetInlineObject` does not keep its argument alive.
    _inline_objects: Vec<IDWriteInlineObject>,
    _typographies: Vec<IDWriteTypography>,
}

/// Which side of inline code a pad belongs to; only its outer side may break.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PadSide {
    Leading,
    Trailing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Script {
    Super,
    Sub,
}

#[derive(Clone)]
pub(crate) struct BoxSpec {
    pub id: u64,
    pub index: usize,
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
    pub margin_right: f32,
    pub margin_bottom: f32,
    pub link: Option<Arc<str>>,
    pub pad: Option<PadSide>,
    /// The source text already contains the U+FFFC placeholder at `index`; do not insert
    /// another one. Math uses this so its asset is one selectable character.
    pub placeholder: bool,
    /// Text substituted when the placeholder is copied.
    pub source: Option<Arc<str>>,
}

#[derive(Clone, Copy)]
pub(crate) struct TextOptions<'a> {
    pub family: &'a HSTRING,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub alignment: DWRITE_TEXT_ALIGNMENT,
    pub max_width: f32,
    pub break_words: bool,
    pub line_height: f32,
}

#[derive(Clone)]
pub(crate) struct Asset {
    pub id: u64,
    pub start_utf16: u32,
    /// Source offset of the placeholder this object occupies.
    pub source_index: u32,
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
    pub margin_bottom: f32,
    pub link: Option<Arc<str>>,
    /// Text substituted for the source placeholder when copying a selection.
    pub copy_text: Option<Arc<str>>,
}

#[derive(Clone)]
pub(crate) struct Range {
    pub start_utf16: u32,
    pub len_utf16: u32,
    pub color: Rgba,
    pub background: Option<Rgba>,
    pub highlight: Option<Rgba>,
    pub link: Option<Arc<str>>,
    pub size: f32,
    pub underline: bool,
}

fn create_typography(
    system: &System,
    features: &[(DWRITE_FONT_FEATURE_TAG, u32)],
) -> Result<IDWriteTypography, String> {
    if let Some(typography) = system.typographies.borrow().get(features) {
        return Ok(typography.clone());
    }
    let typography = unsafe { system.factory.CreateTypography() }
        .map_err(|error| format!("cannot create typography: {error:?}"))?;
    for &(nameTag, parameter) in features {
        // An unsupported feature tag is ignored by DirectWrite; keep the others.
        let _ = unsafe { typography.AddFontFeature(DWRITE_FONT_FEATURE { nameTag, parameter }) };
    }
    system
        .typographies
        .borrow_mut()
        .insert(features.to_vec(), typography.clone());
    Ok(typography)
}

impl Text {
    #[cfg(test)]
    pub(crate) fn new(
        system: &System,
        text: &str,
        options: &TextOptions<'_>,
        spans: &[Span],
        boxes: &[BoxSpec],
    ) -> Result<Self, String> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        Self::new_wide(system, &wide, options, spans, boxes)
    }

    pub(crate) fn new_wide(
        system: &System,
        text: &[u16],
        options: &TextOptions<'_>,
        spans: &[Span],
        boxes: &[BoxSpec],
    ) -> Result<Self, String> {
        let TextOptions {
            family: base_family,
            size: base_size,
            weight: base_weight,
            italic: base_italic,
            alignment,
            max_width,
            break_words,
            line_height,
        } = *options;
        let (utf16, objects, object_text_offsets, object_layout_starts) = if boxes.is_empty() {
            (Cow::Borrowed(text), Vec::new(), Vec::new(), Vec::new())
        } else {
            let mut utf16 = Vec::with_capacity(text.len() + boxes.len());
            let mut objects = Vec::with_capacity(boxes.len());
            let mut object_text_offsets = Vec::with_capacity(boxes.len());
            let mut object_layout_starts = Vec::with_capacity(boxes.len());
            let mut boxes = boxes.to_vec();
            boxes.sort_by_key(|item| item.index);
            let mut cursor = 0usize;
            for item in &boxes {
                // A box inside a surrogate pair is placed after the whole character.
                let index = ceil_wide_boundary(text, item.index).max(cursor);
                let start;
                if item.placeholder && text.get(index) == Some(&0xFFFC) {
                    // Math supplies its own placeholder character: the layout string and
                    // selection offsets stay aligned with the source text.
                    utf16.extend_from_slice(&text[cursor..=index]);
                    start = utf16.len() as u32 - 1;
                    cursor = index + 1;
                } else {
                    utf16.extend_from_slice(&text[cursor..index]);
                    start = utf16.len() as u32;
                    utf16.push(0xFFFC);
                    object_text_offsets.push(index as u32);
                    object_layout_starts.push(start);
                    cursor = index;
                }
                objects.push((
                    start,
                    item.id,
                    item.width,
                    item.height,
                    item.baseline,
                    item.margin_right,
                    item.margin_bottom,
                    item.link.clone(),
                    item.pad,
                    index as u32,
                    item.source.clone(),
                ));
            }
            utf16.extend_from_slice(&text[cursor..]);
            (
                Cow::Owned(utf16),
                objects,
                object_text_offsets,
                object_layout_starts,
            )
        };

        let family = system.resolve_family(base_family);
        // Include the image margins: an inline box taller than the paragraph line height
        // must switch to default spacing, otherwise DirectWrite clamps the line and the
        // bottom margin is invisible.
        let tallest_object = objects
            .iter()
            .map(|object| object.3 + object.6)
            .fold(0.0f32, f32::max);
        let format = system.text_format(FormatKey {
            family,
            size: base_size.to_bits(),
            weight: base_weight,
            italic: base_italic,
            alignment,
            break_words,
            line_height: line_height.to_bits(),
            uniform_lines: line_height > 0.0 && tallest_object <= line_height,
        })?;
        let layout = unsafe {
            system.factory.CreateTextLayout(
                utf16.as_ptr(),
                utf16.len() as u32,
                &format,
                max_width.max(1.0),
                f32::INFINITY,
            )
        }
        .map_err(|error| format!("cannot create text layout: {error:?}"))?;

        let mut assets = Vec::new();
        let mut inline_objects = Vec::new();
        let mut pad_offsets = Vec::new();
        for (
            start,
            id,
            width,
            height,
            baseline,
            margin_right,
            margin_bottom,
            link,
            pad,
            source_index,
            copy_text,
        ) in objects
        {
            if pad.is_some() {
                pad_offsets.push(start);
            }
            let object = system.inline_object(InlineKey {
                width: (width + margin_right).to_bits(),
                height: (height + margin_bottom).to_bits(),
                baseline: baseline.to_bits(),
                break_before: if pad == Some(PadSide::Trailing) {
                    DWRITE_BREAK_CONDITION_MAY_NOT_BREAK
                } else {
                    DWRITE_BREAK_CONDITION_CAN_BREAK
                },
                break_after: if pad == Some(PadSide::Leading) {
                    DWRITE_BREAK_CONDITION_MAY_NOT_BREAK
                } else {
                    DWRITE_BREAK_CONDITION_CAN_BREAK
                },
            });
            unsafe {
                layout
                    .SetInlineObject(
                        &object,
                        DWRITE_TEXT_RANGE {
                            startPosition: start,
                            length: 1,
                        },
                    )
                    .ok()
                    .map_err(|error| format!("cannot set inline object: {error:?}"))?;
            }
            inline_objects.push(object);
            if pad.is_none() {
                assets.push(Asset {
                    id,
                    start_utf16: start,
                    source_index,
                    width,
                    height,
                    baseline,
                    margin_bottom,
                    link,
                    copy_text,
                });
            }
        }
        let mut ranges = Vec::new();
        let mut typographies = Vec::new();
        let mut ligature_typography = None;
        let mut script_typographies: [Option<IDWriteTypography>; 2] = [None, None];
        // A source offset maps to a layout position by skipping the inline objects
        // inserted before it. Objects at the span edges are padding placeholders and
        // stay outside the range, so a span ending at an image never includes its U+FFFC.
        let layout_start = |offset: usize| {
            let before = object_text_offsets.partition_point(|object| (*object as usize) <= offset);
            (offset + before).min(utf16.len()) as u32
        };
        let layout_end = |offset: usize| {
            let before = object_text_offsets.partition_point(|object| (*object as usize) < offset);
            (offset + before).min(utf16.len()) as u32
        };
        for span in spans {
            if span.start > text.len() || span.end > text.len() {
                return Err("text range is out of bounds".to_string());
            }
            let start = layout_start(span.start);
            let end = layout_end(span.end);
            if end <= start {
                continue;
            }
            let range = DWRITE_TEXT_RANGE {
                startPosition: start,
                length: end - start,
            };
            let family = system.resolve_family(&span.family);
            unsafe {
                let _ = layout.SetFontFamilyName(family.as_ptr(), range);
                let _ = layout.SetFontSize(span.size, range);
                let _ = layout.SetFontWeight(i32::from(span.weight), range);
                let _ = layout.SetFontStyle(
                    if span.italic {
                        DWRITE_FONT_STYLE_ITALIC
                    } else {
                        DWRITE_FONT_STYLE_NORMAL
                    },
                    range,
                );
                let _ = layout.SetUnderline(span.underline, range);
                let _ = layout.SetStrikethrough(span.strike, range);
            }
            let typography = if let Some(script) = span.script {
                let slot = match script {
                    Script::Super => 0,
                    Script::Sub => 1,
                };
                if script_typographies[slot].is_none() {
                    let typography = create_typography(
                        system,
                        &[(
                            match script {
                                Script::Super => DWRITE_FONT_FEATURE_TAG_SUPERSCRIPT,
                                Script::Sub => DWRITE_FONT_FEATURE_TAG_SUBSCRIPT,
                            },
                            1,
                        )],
                    )?;
                    typographies.push(typography.clone());
                    script_typographies[slot] = Some(typography);
                }
                script_typographies[slot].as_ref()
            } else if span.ligatures {
                if ligature_typography.is_none() {
                    let typography = create_typography(
                        system,
                        &[
                            (DWRITE_FONT_FEATURE_TAG_STANDARD_LIGATURES, 1),
                            (DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_ALTERNATES, 1),
                            (DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_LIGATURES, 1),
                        ],
                    )?;
                    typographies.push(typography.clone());
                    ligature_typography = Some(typography);
                }
                ligature_typography.as_ref()
            } else {
                None
            };
            if let Some(typography) = typography {
                unsafe {
                    let _ = layout.SetTypography(typography, range);
                }
            }
            ranges.push(Range {
                start_utf16: start,
                len_utf16: end - start,
                color: span.color,
                background: span.background,
                highlight: span.highlight,
                link: span.link.clone(),
                size: span.size,
                underline: span.underline,
            });
        }
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut metrics) }
            .ok()
            .map_err(|error| format!("cannot measure text layout: {error:?}"))?;
        let has_links = ranges.iter().any(|range| range.link.is_some());
        Ok(Self {
            layout,
            width: metrics.width,
            height: metrics.height,
            object_text_offsets,
            object_layout_starts,
            ranges,
            assets,
            pad_offsets,
            style_epoch: Cell::new(0),
            selection_epoch: Cell::new(0),
            has_selection: Cell::new(false),
            has_links,
            _inline_objects: inline_objects,
            _typographies: typographies,
        })
    }

    pub(crate) fn text_offset(&self, layout_position: u32) -> usize {
        let position = layout_position as usize;
        let objects = self
            .object_layout_starts
            .partition_point(|start| (*start as usize) < position);
        position.saturating_sub(objects)
    }

    pub(crate) fn selection_range(&self, start: usize, end: usize) -> (u32, u32) {
        self.trim_selection(self.layout_start(start), self.layout_end(end))
    }

    fn layout_start(&self, text_offset: usize) -> u32 {
        let objects = self
            .object_text_offsets
            .partition_point(|object| (*object as usize) <= text_offset);
        (text_offset + objects) as u32
    }

    fn layout_end(&self, text_offset: usize) -> u32 {
        let objects = self
            .object_text_offsets
            .partition_point(|object| (*object as usize) < text_offset);
        (text_offset + objects) as u32
    }

    pub(crate) fn trim_selection(&self, mut start: u32, mut end: u32) -> (u32, u32) {
        if self.pad_offsets.is_empty() {
            return (start, end);
        }
        while start < end && self.pad_offsets.binary_search(&start).is_ok() {
            start += 1;
        }
        while end > start && self.pad_offsets.binary_search(&(end - 1)).is_ok() {
            end -= 1;
        }
        (start, end)
    }

    /// Full line width, including alignment whitespace (needed for hit testing).
    pub(crate) fn extent_width(&self) -> f32 {
        let extent = unsafe { self.layout.GetMaxWidth() };
        if extent.is_finite() {
            extent.max(1.0)
        } else {
            self.width.max(1.0)
        }
    }

    pub(crate) fn hit_test(&self, x: f32, y: f32) -> Option<(DWRITE_HIT_TEST_METRICS, bool)> {
        let mut trailing = BOOL::default();
        let mut inside = BOOL::default();
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            if self
                .layout
                .HitTestPoint(x, y, &mut trailing, &mut inside, &mut metrics)
                .is_err()
            {
                return None;
            }
        }
        Some((metrics, trailing.as_bool()))
    }

    /// Baseline of the line whose top is `top`.
    pub(crate) fn line_baseline_at(&self, top: f32) -> Option<f32> {
        let mut count = 0u32;
        // With a NULL buffer DWrite returns E_INVALIDARG/insufficient-buffer but still
        // writes the line count; only `count` is meaningful here.
        let _ = unsafe { self.layout.GetLineMetrics(None, 0, &mut count) };
        if count == 0 {
            return None;
        }
        let mut metrics = vec![DWRITE_LINE_METRICS::default(); count as usize];
        let mut actual = 0u32;
        if unsafe {
            self.layout
                .GetLineMetrics(Some(metrics.as_mut_ptr()), count, &mut actual)
        }
        .is_err()
            || actual == 0
        {
            return None;
        }
        let mut line_top = 0.0;
        for (index, line) in metrics[..actual as usize].iter().enumerate() {
            let bottom = line_top + line.height;
            if top < bottom || index + 1 == actual as usize {
                return Some(line_top + line.baseline);
            }
            line_top = bottom;
        }
        None
    }

    pub(crate) fn hit_test_range(&self, start: u32, len: u32) -> Vec<DWRITE_HIT_TEST_METRICS> {
        if len == 0 {
            return Vec::new();
        }
        let mut needed = 0u32;
        unsafe {
            if self
                .layout
                .HitTestTextRange(start, len, 0.0, 0.0, None, 0, &mut needed)
                .is_ok()
            {
                return Vec::new();
            }
        }
        if needed == 0 {
            return Vec::new();
        }
        let mut metrics = vec![DWRITE_HIT_TEST_METRICS::default(); needed as usize];
        let mut count = 0u32;
        unsafe {
            if self
                .layout
                .HitTestTextRange(
                    start,
                    len,
                    0.0,
                    0.0,
                    Some(metrics.as_mut_ptr()),
                    metrics.len() as u32,
                    &mut count,
                )
                .is_err()
            {
                return Vec::new();
            }
            metrics.truncate((count as usize).min(metrics.len()));
            metrics
        }
    }
}

#[implement(IDWriteInlineObject)]
struct InlineAsset {
    width: f32,
    height: f32,
    baseline: f32,
    break_before: DWRITE_BREAK_CONDITION,
    break_after: DWRITE_BREAK_CONDITION,
}

impl IDWriteInlineObject_Impl for InlineAsset_Impl {
    fn Draw(
        &self,
        _clientdrawingcontext: *const core::ffi::c_void,
        _renderer: Ref<IDWriteTextRenderer>,
        _originx: f32,
        _originy: f32,
        _issideways: windows_core::BOOL,
        _isrighttoleft: windows_core::BOOL,
        _clientdrawingeffect: Ref<windows_core::IUnknown>,
    ) -> windows_core::HRESULT {
        windows_core::HRESULT(0)
    }

    fn GetMetrics(&self, metrics: *mut DWRITE_INLINE_OBJECT_METRICS) -> windows_core::HRESULT {
        unsafe {
            metrics.write(DWRITE_INLINE_OBJECT_METRICS {
                width: self.width,
                height: self.height,
                baseline: self.baseline,
                supportsSideways: false.into(),
            });
        }
        windows_core::HRESULT(0)
    }

    fn GetOverhangMetrics(&self, overhangs: *mut DWRITE_OVERHANG_METRICS) -> windows_core::HRESULT {
        unsafe { overhangs.write(DWRITE_OVERHANG_METRICS::default()) };
        windows_core::HRESULT(0)
    }

    fn GetBreakConditions(
        &self,
        before: *mut DWRITE_BREAK_CONDITION,
        after: *mut DWRITE_BREAK_CONDITION,
    ) -> windows_core::HRESULT {
        unsafe {
            before.write(self.break_before);
            after.write(self.break_after);
        }
        windows_core::HRESULT(0)
    }
}

fn trim_whitespace(mut value: &[u16]) -> &[u16] {
    while !value.is_empty() {
        let Some(Ok(character)) = char::decode_utf16(value.iter().copied()).next() else {
            break;
        };
        if !character.is_whitespace() {
            break;
        }
        value = &value[character.len_utf16()..];
    }
    while !value.is_empty() {
        let end = value.len();
        let start = if (0xDC00..=0xDFFF).contains(&value[end - 1])
            && end > 1
            && (0xD800..=0xDBFF).contains(&value[end - 2])
        {
            end - 2
        } else {
            end - 1
        };
        if matches!(
            char::decode_utf16(value[start..].iter().copied()).next(),
            Some(Ok(character)) if character.is_whitespace()
        ) {
            value = &value[..start];
        } else {
            break;
        }
    }
    value
}

fn trim_family_candidate(value: &[u16]) -> &[u16] {
    let mut value = trim_whitespace(value);
    while value
        .first()
        .is_some_and(|unit| *unit == u16::from(b'"') || *unit == u16::from(b'\''))
    {
        value = &value[1..];
    }
    while value
        .last()
        .is_some_and(|unit| *unit == u16::from(b'"') || *unit == u16::from(b'\''))
    {
        value = &value[..value.len() - 1];
    }
    value
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&unit)
}

fn ceil_wide_boundary(text: &[u16], index: usize) -> usize {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::Windows::Win32::DWRITE_TEXT_ALIGNMENT_LEADING;

    fn options<'a>(family: &'a HSTRING) -> TextOptions<'a> {
        TextOptions {
            family,
            size: 14.0,
            weight: 400,
            italic: false,
            alignment: DWRITE_TEXT_ALIGNMENT_LEADING,
            max_width: 200.0,
            break_words: false,
            line_height: 18.0,
        }
    }

    fn span() -> Span {
        Span {
            start: 0,
            end: 4,
            family: HSTRING::from("Segoe UI"),
            size: 14.0,
            weight: 400,
            italic: false,
            color: Rgba::rgb(0, 0, 0),
            background: None,
            highlight: None,
            link: None,
            underline: false,
            strike: false,
            script: None,
            ligatures: false,
        }
    }

    #[test]
    fn code_spans_create_ligature_typography() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Cascadia Code");
        let base = Span {
            start: 0,
            end: 2,
            family: family.clone(),
            size: 16.0,
            ..span()
        };
        let plain = Text::new(
            &system,
            "==",
            &TextOptions {
                size: 16.0,
                line_height: 24.0,
                ..options(&family)
            },
            std::slice::from_ref(&base),
            &[],
        )
        .expect("plain layout");
        let ligature = Text::new(
            &system,
            "==",
            &TextOptions {
                size: 16.0,
                line_height: 24.0,
                ..options(&family)
            },
            &[Span {
                ligatures: true,
                ..base
            }],
            &[],
        )
        .expect("ligature layout");
        assert!(plain._typographies.is_empty());
        assert_eq!(ligature._typographies.len(), 1);
    }

    #[test]
    fn superscript_spans_apply_open_type_typography() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Segoe UI");
        let plain_text = Span {
            start: 0,
            end: 2,
            size: 20.0,
            ..span()
        };
        let base = span();
        let plain = Text::new(
            &system,
            "x2",
            &TextOptions {
                size: 20.0,
                line_height: 28.0,
                ..options(&family)
            },
            &[plain_text],
            &[],
        )
        .expect("plain layout");
        let superscript = Span {
            start: 0,
            end: 1,
            size: 20.0,
            ..base.clone()
        };
        let power = Span {
            start: 1,
            end: 2,
            size: 20.0,
            script: Some(Script::Super),
            ..base
        };
        let scripted = Text::new(
            &system,
            "x2",
            &TextOptions {
                size: 20.0,
                line_height: 28.0,
                ..options(&family)
            },
            &[superscript, power],
            &[],
        )
        .expect("superscript layout");
        assert_eq!(scripted._typographies.len(), 1);
        assert!(
            (scripted.width - plain.width).abs() > 0.01,
            "superscript should change the glyph advance: {} vs {}",
            scripted.width,
            plain.width
        );
    }

    #[test]
    fn a_span_ending_at_an_image_does_not_include_the_image() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Segoe UI");
        let text = Text::new(
            &system,
            "text",
            &options(&family),
            &[span()],
            &[BoxSpec {
                id: 7,
                index: 4,
                width: 20.0,
                height: 20.0,
                baseline: 20.0,
                margin_right: 0.0,
                margin_bottom: 0.0,
                link: None,
                pad: None,
                placeholder: false,
                source: None,
            }],
        )
        .expect("text layout");
        assert_eq!(text.ranges[0].start_utf16, 0);
        assert_eq!(text.ranges[0].len_utf16, 4);
    }

    #[test]
    fn inline_boxes_are_laid_out_and_can_be_hit_tested() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Segoe UI");
        let text = Text::new(
            &system,
            "text",
            &options(&family),
            &[span()],
            &[BoxSpec {
                id: 7,
                index: 0,
                width: 20.0,
                height: 10.0,
                baseline: 8.0,
                margin_right: 0.0,
                margin_bottom: 0.0,
                link: None,
                pad: None,
                placeholder: false,
                source: None,
            }],
        )
        .expect("text layout");
        assert_eq!(text.assets.len(), 1);
        assert_eq!(text.assets[0].id, 7);
        assert_eq!(text.assets[0].start_utf16, 0);
        assert!(text.width > 20.0);
        assert!(text.hit_test(5.0, 5.0).is_some());
        assert!(!text.hit_test_range(1, 4).is_empty());
    }

    #[test]
    fn padding_objects_reserve_space_on_both_sides_of_inline_code() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Segoe UI");
        let flat = |boxes: &[BoxSpec]| {
            Text::new(&system, "code", &options(&family), &[span()], boxes).expect("text layout")
        };
        let pad = |index| BoxSpec {
            id: 0,
            index,
            width: 4.0,
            height: 0.0,
            baseline: 0.0,
            margin_right: 0.0,
            margin_bottom: 0.0,
            link: None,
            pad: Some(PadSide::Leading),
            placeholder: false,
            source: None,
        };
        let plain = flat(&[]);
        let padded = flat(&[
            pad(0),
            BoxSpec {
                pad: Some(PadSide::Trailing),
                ..pad(4)
            },
        ]);
        let plain_metric = plain.hit_test_range(0, 1)[0];
        let padded_metric = padded.hit_test_range(1, 1)[0];
        assert!((padded_metric.left - plain_metric.left - 4.0).abs() < 0.01);
        assert_eq!(padded.ranges[0].start_utf16, 1);
        assert_eq!(padded.ranges[0].len_utf16, 4);
    }

    #[test]
    fn wide_offsets_and_objects_stay_in_code_units() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Segoe UI");
        let wide: Vec<u16> = "a😀b".encode_utf16().collect();
        let text = Text::new_wide(
            &system,
            &wide,
            &options(&family),
            &[Span {
                start: 1,
                end: 3,
                ..span()
            }],
            &[BoxSpec {
                id: 7,
                index: 1,
                width: 4.0,
                height: 0.0,
                baseline: 0.0,
                margin_right: 0.0,
                margin_bottom: 0.0,
                link: None,
                pad: None,
                placeholder: false,
                source: None,
            }],
        )
        .expect("text layout");
        assert_eq!(text.ranges[0].start_utf16, 2);
        assert_eq!(text.ranges[0].len_utf16, 2);
        assert_eq!(text.assets[0].start_utf16, 1);
        assert_eq!(text.selection_range(1, 3), (2, 4));
        assert_eq!(text.text_offset(2), 1);
        assert_eq!(text.text_offset(4), 3);
    }

    #[test]
    fn identical_inline_objects_are_reused() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Segoe UI");
        let object = || BoxSpec {
            id: 7,
            index: 0,
            width: 20.0,
            height: 10.0,
            baseline: 8.0,
            margin_right: 0.0,
            margin_bottom: 0.0,
            link: None,
            pad: None,
            placeholder: false,
            source: None,
        };
        let _first = Text::new(&system, "text", &options(&family), &[span()], &[object()])
            .expect("first layout");
        let _second = Text::new(&system, "more", &options(&family), &[span()], &[object()])
            .expect("second layout");
        assert_eq!(system.inline_objects.borrow().len(), 1);
    }

    #[test]
    fn identical_typographies_are_reused() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Segoe UI");
        let ligature = Span {
            ligatures: true,
            ..span()
        };
        let _first = Text::new(
            &system,
            "text",
            &options(&family),
            std::slice::from_ref(&ligature),
            &[],
        )
        .expect("first layout");
        let _second =
            Text::new(&system, "more", &options(&family), &[ligature], &[]).expect("second layout");
        assert_eq!(system.typographies.borrow().len(), 1);
    }

    #[test]
    fn identical_text_formats_are_reused() {
        let system = System::new().expect("DirectWrite factory");
        let family = HSTRING::from("Segoe UI");
        let before = system.formats.borrow().len();
        let _first =
            Text::new(&system, "text", &options(&family), &[span()], &[]).expect("first layout");
        let _second =
            Text::new(&system, "more", &options(&family), &[span()], &[]).expect("second layout");
        assert_eq!(system.formats.borrow().len(), before + 1);
    }

    #[test]
    fn family_lists_resolve_to_the_first_installed_font() {
        let system = System::new().expect("DirectWrite factory");
        assert_eq!(
            system.resolve_family(&HSTRING::from("No Such Font Family 98765, Segoe UI")),
            HSTRING::from("Segoe UI")
        );
        assert_eq!(
            system.resolve_family(&HSTRING::from("\"No Such Font Family 98765\", 'Segoe UI'")),
            HSTRING::from("Segoe UI")
        );
        assert_eq!(
            system.resolve_family(&HSTRING::from("No Such Font Family 98765, Also Missing")),
            HSTRING::from("No Such Font Family 98765")
        );
        let family = system.resolve_family(&HSTRING::from("Cascadia Mono, Consolas, Courier New"));
        assert!(matches!(
            family.to_string_lossy().as_str(),
            "Cascadia Mono" | "Consolas" | "Courier New"
        ));
    }
}
