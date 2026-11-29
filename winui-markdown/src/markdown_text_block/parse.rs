//! md4c callbacks driving the XAML renderer. Raw HTML is not rendered.

#[path = "parse_fallbacks.rs"]
mod fallbacks;
#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;

use crate::elements::{
    Autolink, CodeBlock, DisplayMath, Emphasis, Heading, HyperlinkNode, Image, InlineCode,
    InlineCodeBox, InlineText, LineBreak, ListItem, Node, Paragraph, Quote, ThematicBreak,
};
use crate::markdown_parse::{self, Block, BlockKind, Sink, Span, SpanKind, TextAlign, TextKind};
use crate::renderer::WinUIRenderer;
use crate::winrt::TextAlignment;
use std::rc::Rc;

/// Renders UTF-16 source directly, avoiding a full HSTRING-to-UTF-8 copy.
pub(crate) fn render_wide(renderer: &mut WinUIRenderer, text: &[u16]) {
    let mut driver = Driver::new(renderer);
    markdown_parse::parse_wide(markdown_parse::strip_metadata_wide(text), &mut driver);
    driver.finish();
}

struct ParagraphState {
    flattened: bool,
    has_content: bool,
    pushed: bool,
    pending: Option<DisplayMath>,
}

struct MathSpan {
    display: bool,
    tex: String,
}

#[cfg(feature = "mermaid")]
struct MermaidFence {
    language: String,
    source: String,
}

struct Driver<'r> {
    renderer: &'r mut WinUIRenderer,
    text: Vec<u16>,
    paragraphs: Vec<ParagraphState>,
    blocks: Vec<bool>,
    inlines: Vec<bool>,
    math: Option<MathSpan>,
    image_alt: Option<String>,
    image_title: String,
    image_nesting: usize,
    #[cfg(feature = "mermaid")]
    mermaid: Option<MermaidFence>,
}

impl<'r> Driver<'r> {
    fn new(renderer: &'r mut WinUIRenderer) -> Self {
        Self {
            renderer,
            text: Vec::new(),
            paragraphs: Vec::new(),
            blocks: Vec::new(),
            inlines: Vec::new(),
            math: None,
            image_alt: None,
            image_title: String::new(),
            image_nesting: 0,
            #[cfg(feature = "mermaid")]
            mermaid: None,
        }
    }

    fn state(&self) -> Rc<crate::state::State> {
        self.renderer.state()
    }

    fn flush(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.text);
        self.flush_pending_math();
        self.mark_content();
        if let Ok(inline_text) = InlineText::new_wide(&text) {
            self.renderer.add_inline_leaf(Node::InlineText(inline_text));
        }
    }

    fn add_leaf(&mut self, node: Node) {
        self.flush_pending_math();
        self.mark_content();
        self.renderer.add_inline_leaf(node);
    }

    fn mark_content(&mut self) {
        if let Some(paragraph) = self.paragraphs.last_mut()
            && !paragraph.flattened
        {
            paragraph.has_content = true;
        }
    }

    fn flush_pending_math(&mut self) {
        let Some(math) = self
            .paragraphs
            .last_mut()
            .and_then(|paragraph| paragraph.pending.take())
        else {
            return;
        };
        self.renderer
            .begin_inline_container(Node::DisplayMath(math));
        self.renderer.end_inline_container();
    }

    fn end_inline(&mut self) {
        if self.inlines.pop() == Some(true) {
            self.renderer.end_inline_container();
        }
    }

    fn end_block(&mut self) {
        if self.blocks.pop() == Some(true) {
            self.renderer.end_block();
        }
    }

    fn finish(&mut self) {
        self.flush();
        #[cfg(feature = "mermaid")]
        if let Some(fence) = self.mermaid.take() {
            self.mermaid_diagram(fence);
        }
    }

    fn begin_quote(&mut self) {
        let state = self.state();
        let begun = match Quote::new(&state) {
            Ok(quote) => {
                self.renderer.begin_block(Node::Quote(quote));
                true
            }
            Err(_) => false,
        };
        self.blocks.push(begun);
    }

    fn begin_paragraph(&mut self) {
        let flattened = self.renderer.flatten_item_paragraph();
        let pushed = if flattened {
            false
        } else if let Ok(paragraph) = Paragraph::new() {
            self.renderer
                .begin_inline_container(Node::Paragraph(paragraph));
            true
        } else {
            false
        };
        self.paragraphs.push(ParagraphState {
            flattened,
            has_content: false,
            pushed,
            pending: None,
        });
    }

    fn end_paragraph(&mut self) {
        self.flush();
        let Some(paragraph) = self.paragraphs.pop() else {
            return;
        };
        if let Some(math) = paragraph.pending {
            // Display math that was the paragraph's whole content: the paragraph is
            // dropped and the formula takes its place as a block.
            self.renderer.abandon_paragraph();
            self.renderer.begin_block(Node::DisplayMath(math));
            self.renderer.end_block();
        } else if paragraph.pushed {
            self.renderer.end_inline_container();
        }
    }

    fn begin_heading(&mut self, level: u32) {
        let state = self.state();
        let pushed = match Heading::new(level, &state) {
            Ok(heading) => {
                self.renderer.begin_inline_container(Node::Heading(heading));
                true
            }
            Err(_) => false,
        };
        self.inlines.push(pushed);
    }

    fn begin_code(&mut self, language: String) {
        #[cfg(feature = "mermaid")]
        if crate::mermaid::is_fence_language(&language) {
            self.mermaid = Some(MermaidFence {
                language,
                source: String::new(),
            });
            self.inlines.push(false);
            return;
        }
        let state = self.state();
        let pushed = match CodeBlock::new(&language, &state) {
            Ok(block) => {
                self.renderer.begin_inline_container(Node::CodeBlock(block));
                true
            }
            Err(_) => false,
        };
        self.inlines.push(pushed);
    }

    fn end_code(&mut self) {
        #[cfg(feature = "mermaid")]
        if let Some(fence) = self.mermaid.take() {
            let _ = self.inlines.pop();
            self.mermaid_diagram(fence);
            return;
        }
        self.end_inline();
    }

    fn begin_table(&mut self, columns: i32, rows: i32) {
        let begun = self.renderer.begin_table(columns, rows);
        self.blocks.push(begun);
    }

    fn begin_cell(&mut self, alignment: Option<TextAlign>, is_header: bool) {
        let alignment = match alignment {
            Some(TextAlign::Left) => TextAlignment::Left,
            Some(TextAlign::Center) => TextAlignment::Center,
            Some(TextAlign::Right) => TextAlignment::Right,
            None => self.renderer.default_cell_alignment(),
        };
        let begun = self.renderer.begin_cell(alignment, is_header);
        self.blocks.push(begun);
    }

    fn begin_footnote_def(&mut self, id: u32) {
        let state = self.state();
        let begun = match ListItem::new(&state) {
            Ok(mut item) => {
                item.set_bullet(1, &format!("[{id}] ")).ok();
                self.renderer.begin_block(Node::ListItem(item));
                true
            }
            Err(_) => false,
        };
        self.blocks.push(begun);
    }

    fn begin_emphasis(&mut self, apply: impl FnOnce(&mut Emphasis) -> windows_core::Result<()>) {
        let pushed = match Emphasis::new() {
            Ok(mut emphasis) => {
                apply(&mut emphasis).ok();
                self.renderer
                    .begin_inline_container(Node::Emphasis(emphasis));
                true
            }
            Err(_) => false,
        };
        self.inlines.push(pushed);
        if pushed {
            self.mark_content();
        }
    }

    fn begin_link(&mut self, url: &str, autolink: bool) {
        let state = self.state();
        let base_url = self.renderer.base_url();
        let pushed = if autolink {
            match Autolink::new(url, &base_url, &state) {
                Ok(link) => {
                    self.renderer.begin_inline_container(Node::Autolink(link));
                    true
                }
                Err(_) => false,
            }
        } else {
            match HyperlinkNode::new(url, &base_url) {
                Ok(node) => {
                    self.renderer.begin_inline_container(Node::Hyperlink(node));
                    true
                }
                Err(_) => false,
            }
        };
        self.inlines.push(pushed);
        if pushed {
            self.mark_content();
        }
    }

    fn begin_image(&mut self, src: &str, title: &str) {
        self.image_alt = Some(String::new());
        self.image_title = title.to_string();
        let state = self.state();
        let base_url = self.renderer.base_url();
        if let Ok(image) = Image::new(src, &base_url, &state) {
            let handle = image.handle();
            self.add_leaf(Node::Image(image));
            self.renderer.track_last_image(handle);
        }
        // The image is a leaf, not a container: its alt text is the tooltip, not content.
        self.inlines.push(false);
    }

    fn end_image(&mut self) {
        debug_assert_eq!(self.image_nesting, 0, "nested image span left open");
        let _ = self.inlines.pop();
        let alt = self.image_alt.take().unwrap_or_default();
        if self.renderer.last_image.is_some() {
            let tooltip = if self.image_title.is_empty() {
                alt
            } else {
                std::mem::take(&mut self.image_title)
            };
            if !tooltip.is_empty() {
                self.renderer.set_last_image_tooltip(&tooltip);
            }
        }
        self.image_title.clear();
        self.renderer.last_image = None;
    }

    fn begin_inline_code(&mut self) {
        let state = self.state();
        let node = if self.renderer.is_within_hyperlink() {
            InlineCode::new(&state).ok().map(Node::InlineCode)
        } else {
            InlineCodeBox::new(&state).ok().map(Node::InlineCodeBox)
        };
        match node {
            Some(node) => {
                self.renderer.begin_inline_container(node);
                self.inlines.push(true);
                self.mark_content();
            }
            None => self.inlines.push(false),
        }
    }

    fn begin_math(&mut self, display: bool) {
        self.math = Some(MathSpan {
            display,
            tex: String::new(),
        });
        self.inlines.push(false);
    }

    fn end_math(&mut self) {
        let _ = self.inlines.pop();
        let Some(math) = self.math.take() else {
            return;
        };
        if math.display {
            match self.display_math(&math.tex) {
                Ok(block) => self.place_display_math(block),
                Err(_) => self.display_math_fallback(&math.tex),
            }
        } else {
            match crate::elements::InlineMath::new(&math.tex, &self.state()) {
                Ok(inline) => self.add_leaf(Node::InlineMath(inline)),
                Err(_) => self.inline_code(&math.tex),
            }
        }
    }

    fn place_display_math(&mut self, math: DisplayMath) {
        if let Some(paragraph) = self.paragraphs.last_mut()
            && !paragraph.flattened
            && !paragraph.has_content
        {
            paragraph.pending = Some(math);
            return;
        }
        self.flush_pending_math();
        self.mark_content();
        self.renderer
            .begin_inline_container(Node::DisplayMath(math));
        self.renderer.end_inline_container();
    }

    fn inline_code(&mut self, text: &str) {
        self.flush_pending_math();
        self.mark_content();
        let state = self.state();
        let node = if self.renderer.is_within_hyperlink() {
            InlineCode::new(&state).ok().map(Node::InlineCode)
        } else {
            InlineCodeBox::new(&state).ok().map(Node::InlineCodeBox)
        };
        if let Some(node) = node {
            self.renderer.begin_inline_container(node);
            if let Ok(label) = InlineText::new(text) {
                self.renderer.add_inline_leaf(Node::InlineText(label));
            }
            self.renderer.end_inline_container();
        }
    }

    fn footnote_reference(&mut self, id: u32) {
        if let Ok(mut emphasis) = Emphasis::new() {
            emphasis.set_superscript().ok();
            self.flush_pending_math();
            self.mark_content();
            self.renderer
                .begin_inline_container(Node::Emphasis(emphasis));
            if let Ok(text) = InlineText::new(&format!("[{id}]")) {
                self.renderer.add_inline_leaf(Node::InlineText(text));
            }
            self.renderer.end_inline_container();
        }
        // The reference is complete within its `enter_span`; the matching `leave_span`
        // only pops this entry.
        self.inlines.push(false);
    }
}

impl Sink for Driver<'_> {
    fn enter_block(&mut self, block: Block) {
        self.flush();
        match block {
            Block::Doc
            | Block::Html
            | Block::Thead
            | Block::Tbody
            | Block::FootnoteDefs
            | Block::Blank => {}
            Block::Quote | Block::Admonition { .. } => self.begin_quote(),
            Block::Ul => self.renderer.begin_list(false, 1),
            Block::Ol { start } => self.renderer.begin_list(true, start as u64),
            Block::Li { task } => {
                let begun = self.renderer.begin_item(task);
                self.blocks.push(begun);
            }
            Block::Hr => {
                if let Ok(rule) = ThematicBreak::new(&self.state()) {
                    self.add_leaf(Node::ThematicBreak(rule));
                }
            }
            Block::Heading { level } => self.begin_heading(level),
            Block::Code { language, .. } => self.begin_code(language),
            Block::Paragraph => self.begin_paragraph(),
            Block::Table { columns, rows } => self.begin_table(columns, rows),
            Block::Tr => self.renderer.current_column = 0,
            Block::Th { align } => self.begin_cell(align, true),
            Block::Td { align } => self.begin_cell(align, false),
            Block::FootnoteDef { id } => self.begin_footnote_def(id),
        }
    }

    fn leave_block(&mut self, kind: BlockKind) {
        self.flush();
        match kind {
            BlockKind::Paragraph => self.end_paragraph(),
            BlockKind::Heading => self.end_inline(),
            BlockKind::Code => self.end_code(),
            BlockKind::Quote
            | BlockKind::Admonition
            | BlockKind::Table
            | BlockKind::Th
            | BlockKind::Td
            | BlockKind::FootnoteDef => self.end_block(),
            BlockKind::Li => {
                let begun = self.blocks.pop() == Some(true);
                self.renderer.end_item(begun);
            }
            BlockKind::Ul | BlockKind::Ol => self.renderer.end_list(),
            BlockKind::Tr => self.renderer.current_row += 1,
            BlockKind::Doc
            | BlockKind::Hr
            | BlockKind::Html
            | BlockKind::Thead
            | BlockKind::Tbody
            | BlockKind::FootnoteDefs
            | BlockKind::Blank => {}
        }
    }

    fn enter_span(&mut self, span: Span) {
        self.flush();
        if self.image_alt.is_some() {
            // The alt text may contain emphasis and code: it is read as text, not built.
            if matches!(&span, Span::Image { .. }) {
                self.image_nesting += 1;
            }
            self.inlines.push(false);
            return;
        }
        match span {
            Span::Em => self.begin_emphasis(|emphasis| emphasis.set_italic()),
            Span::Strong => {
                let weight = self.state().bold_font_weight();
                self.begin_emphasis(|emphasis| emphasis.set_bold(weight));
            }
            Span::Del => self.begin_emphasis(|emphasis| emphasis.set_strike_through()),
            Span::Link { href, autolink } => self.begin_link(&href, autolink),
            Span::Wikilink { target } => self.begin_link(&target, true),
            Span::Superscript => self.begin_emphasis(|emphasis| emphasis.set_superscript()),
            Span::Subscript => self.begin_emphasis(|emphasis| emphasis.set_subscript()),
            Span::Image { src, title } => self.begin_image(&src, &title),
            Span::Code => self.begin_inline_code(),
            Span::Math => self.begin_math(false),
            Span::MathDisplay => self.begin_math(true),
            Span::FootnoteRef { id } => self.footnote_reference(id),
            // The XAML control does not paint inline backgrounds; keep the text plain.
            Span::Mark => self.inlines.push(false),
            Span::Plain => self.inlines.push(false),
        }
    }

    fn leave_span(&mut self, kind: SpanKind) {
        self.flush();
        match kind {
            SpanKind::Math | SpanKind::MathDisplay => self.end_math(),
            SpanKind::Image if self.image_nesting > 0 => {
                self.image_nesting -= 1;
                let _ = self.inlines.pop();
            }
            SpanKind::Image => self.end_image(),
            SpanKind::FootnoteRef => {
                let _ = self.inlines.pop();
            }
            _ => self.end_inline(),
        }
    }

    fn text_units(&mut self, kind: TextKind, units: &[u16]) {
        match kind {
            TextKind::Text => {
                if let Some(alt) = self.image_alt.as_mut() {
                    alt.push_str(&String::from_utf16_lossy(units));
                } else {
                    self.text.extend_from_slice(units);
                }
            }
            TextKind::Code => {
                if let Some(alt) = self.image_alt.as_mut() {
                    alt.push_str(&String::from_utf16_lossy(units));
                    return;
                }
                #[cfg(feature = "mermaid")]
                if let Some(fence) = self.mermaid.as_mut() {
                    fence.source.push_str(&String::from_utf16_lossy(units));
                    return;
                }
                if !self.renderer.add_code_text_wide(units) {
                    // An inline code span: buffered like any other run.
                    self.text.extend_from_slice(units);
                }
            }
            // Raw HTML is not rendered, and TeX is a UTF-8 adapter for the math renderer.
            TextKind::Html => {}
            TextKind::Math => {
                let text = String::from_utf16_lossy(units);
                if let Some(alt) = self.image_alt.as_mut() {
                    alt.push_str(&text);
                } else if let Some(math) = self.math.as_mut() {
                    math.tex.push_str(&text);
                }
            }
            TextKind::Br => self.text(TextKind::Br, ""),
            TextKind::SoftBr => self.text(TextKind::SoftBr, ""),
        }
    }

    fn text(&mut self, kind: TextKind, text: &str) {
        match kind {
            TextKind::Text => {
                if let Some(alt) = self.image_alt.as_mut() {
                    alt.push_str(text);
                } else {
                    self.text.extend(text.encode_utf16());
                }
            }
            TextKind::Br => {
                self.flush();
                if self.image_alt.is_none()
                    && let Ok(line_break) = LineBreak::new()
                {
                    self.add_leaf(Node::LineBreak(line_break));
                }
            }
            TextKind::SoftBr => {
                if let Some(alt) = self.image_alt.as_mut() {
                    alt.push(' ');
                } else {
                    self.text.push(u16::from(b' '));
                }
            }
            TextKind::Code => {
                if let Some(alt) = self.image_alt.as_mut() {
                    alt.push_str(text);
                    return;
                }
                #[cfg(feature = "mermaid")]
                if let Some(fence) = self.mermaid.as_mut() {
                    fence.source.push_str(text);
                    return;
                }
                if !self.renderer.add_code_text(text) {
                    // An inline code span: buffered like any other run.
                    self.text.extend(text.encode_utf16());
                }
            }
            // Raw HTML is not rendered - neither a block (its lines arrive as HTML text,
            // trailing newlines included) nor an inline tag.
            TextKind::Html => {}
            TextKind::Math => {
                if let Some(alt) = self.image_alt.as_mut() {
                    alt.push_str(text);
                } else if let Some(math) = self.math.as_mut() {
                    math.tex.push_str(text);
                }
            }
        }
    }
}
