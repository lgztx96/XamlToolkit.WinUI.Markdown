//! The md4c bindings (UTF-8 build) and the C-to-Rust trampoline.
//!
//! The C parser reports the document through five callbacks; this module decodes their
//! raw `detail` structures into [`Block`]/[`Span`] values (entity-decoding the string
//! attributes) and hands them to a [`Sink`]. The renderer's driver implements the sink;
//! the parser tests implement it with a trace recorder, so both exercise the same
//! decoding path.
//!
//! Raw HTML is reported as `MD_TEXT_HTML`; the sink receives it and decides (the control
//! drops it - raw HTML is not rendered).

use std::ffi::{c_char, c_void};
use windows_core::HSTRING;

/// The flags the control parses with: GFM tables/task lists/strikethrough, permissive
/// autolinks, admonitions (`> [!NOTE]`), footnotes, wikilinks, intraword sub/superscripts
/// and `==highlight==`. Raw HTML stays enabled so its text arrives as `MD_TEXT_HTML`
/// (a disabled HTML parser would render `<b>` as literal text instead).
const FLAGS: u32 = MD_FLAG_TABLES
    | MD_FLAG_STRIKETHROUGH
    | MD_FLAG_TASKLISTS
    | MD_FLAG_PERMISSIVEAUTOLINKS
    | MD_FLAG_LATEXMATHSPANS
    | MD_FLAG_WIKILINKS
    | MD_FLAG_ADMONITIONS
    | MD_FLAG_FOOTNOTES
    | MD_FLAG_SUPERSCRIPTS
    | MD_FLAG_SUBSCRIPTS
    | MD_FLAG_HIGHLIGHT;

// The part of md4c.h this module needs. `MD_BLOCKTYPE`, `MD_SPANTYPE`, `MD_TEXTTYPE` and
// `MD_ALIGN` are C `int` enums; the block/span/text callbacks pass a pointer to the
// type-specific detail structure.

const MD_BLOCK_DOC: i32 = 0;
const MD_BLOCK_QUOTE: i32 = 1;
const MD_BLOCK_UL: i32 = 2;
const MD_BLOCK_OL: i32 = 3;
const MD_BLOCK_LI: i32 = 4;
const MD_BLOCK_HR: i32 = 5;
const MD_BLOCK_H: i32 = 6;
const MD_BLOCK_CODE: i32 = 7;
const MD_BLOCK_HTML: i32 = 8;
const MD_BLOCK_P: i32 = 9;
const MD_BLOCK_TABLE: i32 = 10;
const MD_BLOCK_THEAD: i32 = 11;
const MD_BLOCK_TBODY: i32 = 12;
const MD_BLOCK_TR: i32 = 13;
const MD_BLOCK_TH: i32 = 14;
const MD_BLOCK_TD: i32 = 15;
const MD_BLOCK_FOOTNOTE_DEF_SECTION: i32 = 16;
const MD_BLOCK_FOOTNOTE_DEF: i32 = 17;
const MD_BLOCK_ADMONITION: i32 = 18;
const MD_BLOCK_BLANK: i32 = 19;

const MD_SPAN_EM: i32 = 0;
const MD_SPAN_STRONG: i32 = 1;
const MD_SPAN_A: i32 = 2;
const MD_SPAN_IMG: i32 = 3;
const MD_SPAN_CODE: i32 = 4;
const MD_SPAN_INS: i32 = 5;
const MD_SPAN_DEL: i32 = 6;
const MD_SPAN_LATEXMATH: i32 = 7;
const MD_SPAN_LATEXMATH_DISPLAY: i32 = 8;
const MD_SPAN_WIKILINK: i32 = 9;
const MD_SPAN_U: i32 = 10;
const MD_SPAN_SPOILER: i32 = 11;
const MD_SPAN_SUPERSCRIPT: i32 = 12;
const MD_SPAN_SUBSCRIPT: i32 = 13;
const MD_SPAN_FOOTNOTE_REF: i32 = 14;
const MD_SPAN_MARK: i32 = 15;

const MD_TEXT_NORMAL: i32 = 0;
const MD_TEXT_NULLCHAR: i32 = 1;
const MD_TEXT_BR: i32 = 2;
const MD_TEXT_SOFTBR: i32 = 3;
const MD_TEXT_ENTITY: i32 = 4;
const MD_TEXT_CODE: i32 = 5;
const MD_TEXT_HTML: i32 = 6;
const MD_TEXT_LATEXMATH: i32 = 7;

const MD_ALIGN_LEFT: i32 = 1;
const MD_ALIGN_CENTER: i32 = 2;
const MD_ALIGN_RIGHT: i32 = 3;

const MD_FLAG_TABLES: u32 = 0x100;
const MD_FLAG_STRIKETHROUGH: u32 = 0x200;
const MD_FLAG_PERMISSIVEURLAUTOLINKS: u32 = 0x4;
const MD_FLAG_PERMISSIVEEMAILAUTOLINKS: u32 = 0x8;
const MD_FLAG_PERMISSIVEWWWAUTOLINKS: u32 = 0x400;
const MD_FLAG_TASKLISTS: u32 = 0x800;
const MD_FLAG_LATEXMATHSPANS: u32 = 0x1000;
const MD_FLAG_WIKILINKS: u32 = 0x2000;
const MD_FLAG_SUPERSCRIPTS: u32 = 0x2_0000;
const MD_FLAG_SUBSCRIPTS: u32 = 0x4_0000;
const MD_FLAG_ADMONITIONS: u32 = 0x8_0000;
const MD_FLAG_FOOTNOTES: u32 = 0x10_0000;
const MD_FLAG_HIGHLIGHT: u32 = 0x20_0000;
const MD_FLAG_PERMISSIVEAUTOLINKS: u32 = MD_FLAG_PERMISSIVEEMAILAUTOLINKS
    | MD_FLAG_PERMISSIVEURLAUTOLINKS
    | MD_FLAG_PERMISSIVEWWWAUTOLINKS;

/// A blockquote admonition kind (`> [!NOTE]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdmonitionKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

/// A block, with the detail md4c attached to it.
#[derive(Debug)]
pub(crate) enum Block {
    Doc,
    Quote,
    Admonition { kind: AdmonitionKind },
    Ul,
    Ol { start: u32 },
    Li { task: Option<bool> },
    Hr,
    Heading { level: u32 },
    Code { language: String },
    Html,
    Paragraph,
    Table { columns: i32, rows: i32 },
    Thead,
    Tbody,
    Tr,
    Th { align: Option<TextAlign> },
    Td { align: Option<TextAlign> },
    FootnoteDefs,
    FootnoteDef { id: u32 },
    Blank,
}

/// The bare block type of a `leave_block` call (md4c passes the detail again, but a
/// leaver only needs to know which block it is).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockKind {
    Doc,
    Quote,
    Admonition,
    Ul,
    Ol,
    Li,
    Hr,
    Heading,
    Code,
    Html,
    Paragraph,
    Table,
    Thead,
    Tbody,
    Tr,
    Th,
    Td,
    FootnoteDefs,
    FootnoteDef,
    Blank,
}

/// A table cell's alignment; `None` is md4c's "unspecified" (the document's flow
/// direction decides, as before).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextAlign {
    Left,
    Center,
    Right,
}

/// An inline span, with the detail md4c attached to it.
#[derive(Debug)]
pub(crate) enum Span {
    Em,
    Strong,
    Del,
    Link {
        href: String,
        autolink: bool,
    },
    Image {
        src: String,
        title: String,
    },
    Code,
    Math,
    MathDisplay,
    Wikilink {
        target: String,
    },
    Superscript,
    Subscript,
    FootnoteRef {
        id: u32,
    },
    Mark,
    /// Spans the control does not style (`<ins>`, underline, spoilers): the text inside
    /// them is rendered as plain text.
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpanKind {
    Em,
    Strong,
    Del,
    Link,
    Image,
    Code,
    Math,
    MathDisplay,
    Wikilink,
    Superscript,
    Subscript,
    FootnoteRef,
    Mark,
    Plain,
}

/// One text callback, already decoded (entities expanded, NUL replaced).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextKind {
    Text,
    Br,
    SoftBr,
    Code,
    Html,
    Math,
}

/// What the parser reports. The control's driver implements this; the parser tests
/// implement it with a recorder.
pub(crate) trait Sink {
    fn enter_block(&mut self, block: Block);
    fn leave_block(&mut self, kind: BlockKind);
    fn enter_span(&mut self, span: Span);
    fn leave_span(&mut self, kind: SpanKind);
    fn text(&mut self, kind: TextKind, text: &str);

    /// A text run borrowed from an HSTRING source. The default implementation converts it
    /// to UTF-8; the shared document builder overrides this to retain the HSTRING range.
    fn text_wide(&mut self, kind: TextKind, source: &HSTRING, start: u32, end: u32) {
        let units: &[u16] = source;
        if let Some(slice) = units.get(start as usize..end as usize) {
            let text = String::from_utf16_lossy(slice);
            self.text(kind, &text);
        }
    }

    /// A text run from a UTF-16 buffer without an HSTRING identity. The default
    /// implementation converts it to UTF-8; the document builder owns the units directly.
    fn text_units(&mut self, kind: TextKind, text: &[u16]) {
        let text = String::from_utf16_lossy(text);
        self.text(kind, &text);
    }
}

/// Parses `text`, reporting the document to `sink`. The C parser is synchronous: the
/// borrows erasure of `Context` never outlives this call.
#[cfg(test)]
pub(crate) fn parse(text: &str, sink: &mut dyn Sink) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    parse_wide(&wide, sink);
}

/// Parses UTF-16 text directly. WinRT and DirectWrite use UTF-16 code units, so callers
/// that already hold an HSTRING can avoid the UTF-8 round trip.
pub(crate) fn parse_wide(text: &[u16], sink: &mut dyn Sink) {
    parse_wide_impl(text, sink, None);
}

/// Parses a UTF-16 range while keeping the source HSTRING available to the sink. Ranges
/// reported through [`Sink::text_wide`] are relative to the full HSTRING.
pub(crate) fn parse_hstring(source: &HSTRING, start: usize, len: usize, sink: &mut dyn Sink) {
    let units: &[u16] = source;
    let Some(end) = start.checked_add(len) else {
        return;
    };
    let Some(text) = units.get(start..end) else {
        return;
    };
    parse_wide_impl(text, sink, Some((source, start as u32)));
}

fn parse_wide_impl(text: &[u16], sink: &mut dyn Sink, source: Option<(&HSTRING, u32)>) {
    let base = text.as_ptr();
    let mut context = Context { sink, source, base };
    let parser = MD_PARSER {
        abi_version: 0,
        flags: FLAGS,
        enter_block: Some(enter_block),
        leave_block: Some(leave_block),
        enter_span: Some(enter_span),
        leave_span: Some(leave_span),
        text: Some(text_cb),
        debug_log: None,
        syntax: None,
    };
    let size = u32::try_from(text.len()).unwrap_or(u32::MAX);
    // SAFETY: the parser is the vendored md4c UTF-16 build, the pointer/size describe
    // `text`, and the userdata points at `context`, which outlives the call.
    unsafe {
        md_parse(
            text.as_ptr(),
            size,
            &parser,
            (&raw mut context).cast::<c_void>(),
        );
    }
}

// ---------------------------------------------------------------------------
// The C side
// ---------------------------------------------------------------------------

#[repr(C)]
struct MD_ATTRIBUTE {
    text: *const u16,
    size: u32,
    substr_types: *const i32,
    substr_offsets: *const u32,
}

#[repr(C)]
struct MD_PARSER {
    /// Reserved by md4c 0.6: must be zero.
    abi_version: u32,
    flags: u32,
    enter_block: Option<unsafe extern "C" fn(i32, *mut c_void, *mut c_void) -> i32>,
    leave_block: Option<unsafe extern "C" fn(i32, *mut c_void, *mut c_void) -> i32>,
    enter_span: Option<unsafe extern "C" fn(i32, *mut c_void, *mut c_void) -> i32>,
    leave_span: Option<unsafe extern "C" fn(i32, *mut c_void, *mut c_void) -> i32>,
    text: Option<unsafe extern "C" fn(i32, *const u16, u32, *mut c_void) -> i32>,
    debug_log: Option<unsafe extern "C" fn(*const c_char, *mut c_void)>,
    syntax: Option<unsafe extern "C" fn()>,
}

#[repr(C)]
struct MD_BLOCK_OL_DETAIL {
    start: u32,
    is_tight: i32,
    mark_delimiter: u16,
}

#[repr(C)]
struct MD_BLOCK_LI_DETAIL {
    is_task: i32,
    task_mark: u16,
    task_mark_offset: u32,
}

#[repr(C)]
struct MD_BLOCK_H_DETAIL {
    level: u32,
}

#[repr(C)]
struct MD_BLOCK_CODE_DETAIL {
    info: MD_ATTRIBUTE,
    lang: MD_ATTRIBUTE,
    fence_char: u16,
}

#[repr(C)]
struct MD_BLOCK_TABLE_DETAIL {
    col_count: u32,
    head_row_count: u32,
    body_row_count: u32,
}

#[repr(C)]
struct MD_BLOCK_TD_DETAIL {
    align: i32,
}

#[repr(C)]
struct MD_BLOCK_ADMONITION_DETAIL {
    type_: MD_ATTRIBUTE,
}

#[repr(C)]
struct MD_SPAN_A_DETAIL {
    href: MD_ATTRIBUTE,
    title: MD_ATTRIBUTE,
    is_autolink: i32,
}

#[repr(C)]
struct MD_SPAN_IMG_DETAIL {
    src: MD_ATTRIBUTE,
    title: MD_ATTRIBUTE,
}

#[repr(C)]
struct MD_SPAN_WIKILINK_DETAIL {
    target: MD_ATTRIBUTE,
}

#[repr(C)]
struct MD_SPAN_FOOTNOTE_REF_DETAIL {
    id: u32,
    ref_id: u32,
    label: MD_ATTRIBUTE,
}

#[repr(C)]
struct MD_BLOCK_FOOTNOTE_DEF_DETAIL {
    id: u32,
    ref_count: u32,
    label: MD_ATTRIBUTE,
}

unsafe extern "C" {
    fn md_parse(
        text: *const u16,
        size: u32,
        parser: *const MD_PARSER,
        userdata: *mut c_void,
    ) -> i32;
}

/// The callback context: a sink behind a thin pointer (a `*mut dyn Sink` would be a fat
/// pointer, which `userdata` cannot carry).
struct Context<'a> {
    sink: &'a mut dyn Sink,
    source: Option<(&'a HSTRING, u32)>,
    base: *const u16,
}

/// SAFETY: `userdata` is the `Context` pointer [`parse`] passed to `md_parse`, and the
/// callbacks only run synchronously inside that call.
unsafe fn context<'a>(userdata: *mut c_void) -> Option<&'a mut Context<'a>> {
    if userdata.is_null() {
        return None;
    }
    Some(unsafe { &mut *userdata.cast::<Context<'a>>() })
}

fn text_align(align: i32) -> Option<TextAlign> {
    match align {
        MD_ALIGN_LEFT => Some(TextAlign::Left),
        MD_ALIGN_CENTER => Some(TextAlign::Center),
        MD_ALIGN_RIGHT => Some(TextAlign::Right),
        _ => None,
    }
}

unsafe extern "C" fn enter_block(kind: i32, detail: *mut c_void, userdata: *mut c_void) -> i32 {
    let Some(context) = (unsafe { context(userdata) }) else {
        return 0;
    };
    let block = unsafe { block(kind, detail) };
    context.sink.enter_block(block);
    0
}

unsafe extern "C" fn leave_block(kind: i32, _detail: *mut c_void, userdata: *mut c_void) -> i32 {
    let Some(context) = (unsafe { context(userdata) }) else {
        return 0;
    };
    context.sink.leave_block(block_kind(kind));
    0
}

unsafe extern "C" fn enter_span(kind: i32, detail: *mut c_void, userdata: *mut c_void) -> i32 {
    let Some(context) = (unsafe { context(userdata) }) else {
        return 0;
    };
    let span = unsafe { span(kind, detail) };
    context.sink.enter_span(span);
    0
}

unsafe extern "C" fn leave_span(kind: i32, _detail: *mut c_void, userdata: *mut c_void) -> i32 {
    let Some(context) = (unsafe { context(userdata) }) else {
        return 0;
    };
    context.sink.leave_span(span_kind(kind));
    0
}

unsafe extern "C" fn text_cb(kind: i32, text: *const u16, size: u32, userdata: *mut c_void) -> i32 {
    let Some(context) = (unsafe { context(userdata) }) else {
        return 0;
    };
    let units = if text.is_null() || size == 0 {
        &[][..]
    } else {
        // SAFETY: md4c passes a pointer into the document it was given, with the code
        // unit length of this text run.
        unsafe { std::slice::from_raw_parts(text, size as usize) }
    };
    if let Some((source, base_offset)) = context.source
        && matches!(
            kind,
            MD_TEXT_NORMAL | MD_TEXT_CODE | MD_TEXT_HTML | MD_TEXT_LATEXMATH
        )
        && !text.is_null()
    {
        let units: &[u16] = source;
        let relative = (text as usize)
            .checked_sub(context.base as usize)
            .filter(|delta| delta % size_of::<u16>() == 0)
            .map(|delta| delta / size_of::<u16>());
        if let Some(offset) = relative
            && let Some(end) = (base_offset as usize)
                .checked_add(offset)
                .and_then(|start| start.checked_add(size as usize))
            && end <= units.len()
        {
            context.sink.text_wide(
                match kind {
                    MD_TEXT_CODE => TextKind::Code,
                    MD_TEXT_HTML => TextKind::Html,
                    MD_TEXT_LATEXMATH => TextKind::Math,
                    _ => TextKind::Text,
                },
                source,
                base_offset + offset as u32,
                end as u32,
            );
            return 0;
        }
    }
    match kind {
        MD_TEXT_NORMAL => context.sink.text_units(TextKind::Text, units),
        MD_TEXT_NULLCHAR => context.sink.text(TextKind::Text, "\u{FFFD}"),
        MD_TEXT_BR => context.sink.text(TextKind::Br, ""),
        MD_TEXT_SOFTBR => context.sink.text(TextKind::SoftBr, ""),
        MD_TEXT_ENTITY => context
            .sink
            .text(TextKind::Text, &decode_entity_units(units)),
        MD_TEXT_CODE => context.sink.text_units(TextKind::Code, units),
        MD_TEXT_HTML => context.sink.text_units(TextKind::Html, units),
        MD_TEXT_LATEXMATH => context.sink.text_units(TextKind::Math, units),
        _ => {}
    }
    0
}

/// The document's UTF-16 code units as a string. md4c splits at token boundaries that
/// are generally valid scalar boundaries; malformed input becomes the replacement char.
fn utf16(units: &[u16]) -> std::borrow::Cow<'_, str> {
    String::from_utf16_lossy(units).into()
}

/// SAFETY: `detail` is md4c's detail for `kind`, or NULL for blocks without one.
unsafe fn block(kind: i32, detail: *mut c_void) -> Block {
    match kind {
        MD_BLOCK_DOC => Block::Doc,
        MD_BLOCK_QUOTE => Block::Quote,
        MD_BLOCK_ADMONITION => {
            let kind = if detail.is_null() {
                AdmonitionKind::Note
            } else {
                let detail = unsafe { &*(detail.cast::<MD_BLOCK_ADMONITION_DETAIL>()) };
                match unsafe { attribute(&detail.type_) }
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "tip" => AdmonitionKind::Tip,
                    "important" => AdmonitionKind::Important,
                    "warning" => AdmonitionKind::Warning,
                    "caution" => AdmonitionKind::Caution,
                    _ => AdmonitionKind::Note,
                }
            };
            Block::Admonition { kind }
        }
        MD_BLOCK_UL => Block::Ul,
        MD_BLOCK_OL => {
            let start = if detail.is_null() {
                1
            } else {
                unsafe { (*(detail.cast::<MD_BLOCK_OL_DETAIL>())).start }
            };
            Block::Ol {
                start: start.max(1),
            }
        }
        MD_BLOCK_LI => {
            let task = if detail.is_null() {
                None
            } else {
                let detail = unsafe { &*(detail.cast::<MD_BLOCK_LI_DETAIL>()) };
                if detail.is_task == 0 {
                    None
                } else {
                    Some(detail.task_mark == u16::from(b'x') || detail.task_mark == u16::from(b'X'))
                }
            };
            Block::Li { task }
        }
        MD_BLOCK_HR => Block::Hr,
        MD_BLOCK_H => {
            let level = if detail.is_null() {
                1
            } else {
                unsafe { (*(detail.cast::<MD_BLOCK_H_DETAIL>())).level }
            };
            Block::Heading { level }
        }
        MD_BLOCK_CODE => {
            let language = if detail.is_null() {
                String::new()
            } else {
                let detail = unsafe { &*(detail.cast::<MD_BLOCK_CODE_DETAIL>()) };
                unsafe { attribute(&detail.lang) }
            };
            Block::Code { language }
        }
        MD_BLOCK_HTML => Block::Html,
        MD_BLOCK_P => Block::Paragraph,
        MD_BLOCK_TABLE => {
            let (columns, rows) = if detail.is_null() {
                (0, 0)
            } else {
                let detail = unsafe { &*(detail.cast::<MD_BLOCK_TABLE_DETAIL>()) };
                (
                    detail.col_count as i32,
                    (detail.head_row_count + detail.body_row_count) as i32,
                )
            };
            Block::Table { columns, rows }
        }
        MD_BLOCK_THEAD => Block::Thead,
        MD_BLOCK_TBODY => Block::Tbody,
        MD_BLOCK_TR => Block::Tr,
        MD_BLOCK_TH | MD_BLOCK_TD => {
            let align = if detail.is_null() {
                None
            } else {
                text_align(unsafe { (*(detail.cast::<MD_BLOCK_TD_DETAIL>())).align })
            };
            if kind == MD_BLOCK_TH {
                Block::Th { align }
            } else {
                Block::Td { align }
            }
        }
        MD_BLOCK_FOOTNOTE_DEF_SECTION => Block::FootnoteDefs,
        MD_BLOCK_FOOTNOTE_DEF => {
            let id = if detail.is_null() {
                0
            } else {
                unsafe { (*(detail.cast::<MD_BLOCK_FOOTNOTE_DEF_DETAIL>())).id }
            };
            Block::FootnoteDef { id }
        }
        MD_BLOCK_BLANK => Block::Blank,
        _ => Block::Doc,
    }
}

fn block_kind(kind: i32) -> BlockKind {
    match kind {
        MD_BLOCK_DOC => BlockKind::Doc,
        MD_BLOCK_QUOTE => BlockKind::Quote,
        MD_BLOCK_ADMONITION => BlockKind::Admonition,
        MD_BLOCK_UL => BlockKind::Ul,
        MD_BLOCK_OL => BlockKind::Ol,
        MD_BLOCK_LI => BlockKind::Li,
        MD_BLOCK_HR => BlockKind::Hr,
        MD_BLOCK_H => BlockKind::Heading,
        MD_BLOCK_CODE => BlockKind::Code,
        MD_BLOCK_HTML => BlockKind::Html,
        MD_BLOCK_P => BlockKind::Paragraph,
        MD_BLOCK_TABLE => BlockKind::Table,
        MD_BLOCK_THEAD => BlockKind::Thead,
        MD_BLOCK_TBODY => BlockKind::Tbody,
        MD_BLOCK_TR => BlockKind::Tr,
        MD_BLOCK_TH => BlockKind::Th,
        MD_BLOCK_TD => BlockKind::Td,
        MD_BLOCK_FOOTNOTE_DEF_SECTION => BlockKind::FootnoteDefs,
        MD_BLOCK_FOOTNOTE_DEF => BlockKind::FootnoteDef,
        MD_BLOCK_BLANK => BlockKind::Blank,
        _ => BlockKind::Doc,
    }
}

/// SAFETY: `detail` is md4c's detail for `kind`, or NULL for spans without one.
unsafe fn span(kind: i32, detail: *mut c_void) -> Span {
    match kind {
        MD_SPAN_EM => Span::Em,
        MD_SPAN_STRONG => Span::Strong,
        MD_SPAN_DEL => Span::Del,
        MD_SPAN_A => {
            let (href, autolink) = if detail.is_null() {
                (String::new(), false)
            } else {
                let detail = unsafe { &*(detail.cast::<MD_SPAN_A_DETAIL>()) };
                (unsafe { attribute(&detail.href) }, detail.is_autolink != 0)
            };
            Span::Link { href, autolink }
        }
        MD_SPAN_IMG => {
            let (src, title) = if detail.is_null() {
                (String::new(), String::new())
            } else {
                let detail = unsafe { &*(detail.cast::<MD_SPAN_IMG_DETAIL>()) };
                (unsafe { attribute(&detail.src) }, unsafe {
                    attribute(&detail.title)
                })
            };
            Span::Image { src, title }
        }
        MD_SPAN_CODE => Span::Code,
        MD_SPAN_LATEXMATH => Span::Math,
        MD_SPAN_LATEXMATH_DISPLAY => Span::MathDisplay,
        MD_SPAN_WIKILINK => {
            let target = if detail.is_null() {
                String::new()
            } else {
                unsafe { attribute(&(*(detail.cast::<MD_SPAN_WIKILINK_DETAIL>())).target) }
            };
            Span::Wikilink { target }
        }
        MD_SPAN_FOOTNOTE_REF => {
            let id = if detail.is_null() {
                0
            } else {
                unsafe { (*(detail.cast::<MD_SPAN_FOOTNOTE_REF_DETAIL>())).id }
            };
            Span::FootnoteRef { id }
        }
        MD_SPAN_SUPERSCRIPT => Span::Superscript,
        MD_SPAN_SUBSCRIPT => Span::Subscript,
        MD_SPAN_MARK => Span::Mark,
        MD_SPAN_INS | MD_SPAN_U | MD_SPAN_SPOILER => Span::Plain,
        _ => Span::Plain,
    }
}

fn span_kind(kind: i32) -> SpanKind {
    match kind {
        MD_SPAN_EM => SpanKind::Em,
        MD_SPAN_STRONG => SpanKind::Strong,
        MD_SPAN_DEL => SpanKind::Del,
        MD_SPAN_A => SpanKind::Link,
        MD_SPAN_IMG => SpanKind::Image,
        MD_SPAN_CODE => SpanKind::Code,
        MD_SPAN_LATEXMATH => SpanKind::Math,
        MD_SPAN_LATEXMATH_DISPLAY => SpanKind::MathDisplay,
        MD_SPAN_WIKILINK => SpanKind::Wikilink,
        MD_SPAN_SUPERSCRIPT => SpanKind::Superscript,
        MD_SPAN_SUBSCRIPT => SpanKind::Subscript,
        MD_SPAN_FOOTNOTE_REF => SpanKind::FootnoteRef,
        MD_SPAN_MARK => SpanKind::Mark,
        _ => SpanKind::Plain,
    }
}

/// SAFETY: `attribute` is one of md4c's attribute structs; its `text`/`size` and the two
/// parallel arrays describe that string.
unsafe fn attribute(attribute: &MD_ATTRIBUTE) -> String {
    if attribute.text.is_null() || attribute.size == 0 || attribute.substr_offsets.is_null() {
        return String::new();
    }
    let text = unsafe { std::slice::from_raw_parts(attribute.text, attribute.size as usize) };
    let mut decoded = String::with_capacity(text.len());
    let mut index = 0usize;
    loop {
        let offset = unsafe { *attribute.substr_offsets.add(index) } as usize;
        if offset >= text.len() {
            break;
        }
        let end = unsafe { *attribute.substr_offsets.add(index + 1) } as usize;
        let end = end.min(text.len());
        let piece = &text[offset..end];
        let kind = if attribute.substr_types.is_null() {
            MD_TEXT_NORMAL
        } else {
            unsafe { *attribute.substr_types.add(index) }
        };
        if kind == MD_TEXT_ENTITY {
            decoded.push_str(&decode_entity_units(piece));
        } else if kind == MD_TEXT_NULLCHAR {
            decoded.push('\u{FFFD}');
        } else {
            decoded.push_str(&utf16(piece));
        }
        index += 1;
    }
    decoded
}

/// An HTML entity as md4c reports it (`&nbsp;`, `&#65;`, `&#x41;`) decoded the way
/// `md4c-html.c` does: numeric entities by value, named ones through md4c's own table,
/// and anything unknown kept verbatim.
fn decode_entity_units(entity: &[u16]) -> String {
    decode_entity(&String::from_utf16_lossy(entity))
}

fn decode_entity(entity: &str) -> String {
    let mut decoded = String::with_capacity(entity.len());
    let bytes = entity.as_bytes();
    if bytes.len() > 3 && bytes[1] == b'#' {
        let (digits, radix) = if bytes[2] == b'x' || bytes[2] == b'X' {
            (&entity[3..entity.len() - 1], 16)
        } else {
            (&entity[2..entity.len() - 1], 10)
        };
        let codepoint = digits.chars().try_fold(0u32, |value, character| {
            let digit = character.to_digit(radix)?;
            value.checked_mul(radix)?.checked_add(digit)
        });
        match codepoint.and_then(char::from_u32) {
            Some(character) => decoded.push(character),
            None => decoded.push('\u{FFFD}'),
        }
        return decoded;
    }
    // The named-entity table is the Rust port of md4c's `entity.c`; a name it does not
    // know is not an entity, and md4c's contract is to keep it verbatim.
    let Some(codepoints) = crate::markdown_parse::entities::lookup(entity) else {
        decoded.push_str(entity);
        return decoded;
    };
    for codepoint in codepoints {
        if codepoint == 0 {
            break;
        }
        decoded.push(char::from_u32(codepoint).unwrap_or('\u{FFFD}'));
    }
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_named_numeric_and_hex_entities() {
        assert_eq!(decode_entity("&nbsp;"), "\u{A0}");
        assert_eq!(decode_entity("&amp;"), "&");
        assert_eq!(decode_entity("&copy;"), "\u{A9}");
        assert_eq!(decode_entity("&#65;"), "A");
        assert_eq!(decode_entity("&#x41;"), "A");
        // A named entity standing for two code points uses both slots of its table row.
        assert_eq!(decode_entity("&NotEqualTilde;"), "\u{2242}\u{0338}");
    }

    #[test]
    fn keeps_unknown_entities_verbatim() {
        assert_eq!(decode_entity("&notarealentity;"), "&notarealentity;");
        assert_eq!(decode_entity("&#xZZ;"), "\u{FFFD}");
    }

    #[test]
    fn attributes_decode_entities_and_nul_characters() {
        // A one-segment attribute and a two-segment one (the `MD_ATTRIBUTE` contract:
        // offsets start at 0 and end at `size`).
        let text: Vec<u16> = "foo &quot; bar".encode_utf16().collect();
        let types = [MD_TEXT_NORMAL, MD_TEXT_ENTITY, MD_TEXT_NORMAL];
        let offsets = [0u32, 4, 10, text.len() as u32];
        let value = MD_ATTRIBUTE {
            text: text.as_ptr(),
            size: text.len() as u32,
            substr_types: types.as_ptr(),
            substr_offsets: offsets.as_ptr(),
        };
        assert_eq!(unsafe { attribute(&value) }, "foo \" bar");
    }

    #[test]
    fn parses_utf16_and_preserves_surrogate_pairs() {
        #[derive(Default)]
        struct TextSink(String);

        impl Sink for TextSink {
            fn enter_block(&mut self, _block: Block) {}
            fn leave_block(&mut self, _kind: BlockKind) {}
            fn enter_span(&mut self, _span: Span) {}
            fn leave_span(&mut self, _kind: SpanKind) {}
            fn text(&mut self, _kind: TextKind, text: &str) {
                self.0.push_str(text);
            }
        }

        let source: Vec<u16> = "Hello \u{1F600} &amp; \u{4E2D}\u{6587}"
            .encode_utf16()
            .collect();
        let mut sink = TextSink::default();
        parse_wide(&source, &mut sink);
        assert_eq!(sink.0, "Hello \u{1F600} & \u{4E2D}\u{6587}");
    }
}
