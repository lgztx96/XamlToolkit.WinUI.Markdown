//! The fallback policy of the Rust-only math and Mermaid elements: a typeset element when
//! the formula/diagram builds, otherwise the control's pre-math/pre-mermaid placeholder.
//!
//! The decision is a value, never a panic - a broken formula is untrusted document
//! content.

use super::Driver;
#[cfg(feature = "mermaid")]
use super::MermaidFence;
#[cfg(feature = "mermaid")]
use crate::elements::MermaidDiagram;
use crate::elements::{CodeBlock, DisplayMath, Node};

impl Driver<'_> {
    /// Display math: a typeset block when ratex can lay it out. Where it goes (the whole
    /// paragraph, or a block hosted by the running text) is the caller's decision; a
    /// layout failure falls back to a code block. A formula is untrusted document
    /// content, so the error is a value, never a panic.
    pub(super) fn display_math(&mut self, tex: &str) -> std::result::Result<DisplayMath, String> {
        DisplayMath::new(tex, &self.renderer.state())
    }

    /// The pre-math rendering of display math: a code block (with no language).
    pub(super) fn display_math_fallback(&mut self, math: &str) {
        if let Ok(code_block) = CodeBlock::new("", &self.renderer.state()) {
            self.renderer
                .begin_inline_container(Node::CodeBlock(code_block));
            self.renderer.add_code_text(math);
            self.renderer.end_inline_container();
        }
    }

    /// Renders a collected Mermaid fence, or falls back to the code block the fence would
    /// have been without merman. Only synchronous build failures (paragraph/image
    /// construction) select the fallback here; merman itself renders on the pool, and its
    /// failure leaves the placeholder empty rather than replacing a tree that is already
    /// laid out.
    #[cfg(feature = "mermaid")]
    pub(super) fn mermaid_diagram(&mut self, fence: MermaidFence) {
        if !crate::mermaid::is_supported_diagram(&fence.source) {
            self.mermaid_fallback(&fence.language, &fence.source);
            return;
        }
        match MermaidDiagram::new(&fence.source, &self.renderer.state()) {
            Ok(diagram) => {
                self.renderer
                    .begin_inline_container(Node::MermaidDiagram(diagram));
                self.renderer.end_inline_container();
            }
            Err(_) => self.mermaid_fallback(&fence.language, &fence.source),
        }
    }

    /// The pre-mermaid rendering of a fence: a highlighted code block with the fence's
    /// language, exactly what the driver builds for any other fenced block.
    #[cfg(feature = "mermaid")]
    fn mermaid_fallback(&mut self, language: &str, source: &str) {
        if let Ok(code_block) = CodeBlock::new(language, &self.renderer.state()) {
            self.renderer
                .begin_inline_container(Node::CodeBlock(code_block));
            self.renderer.add_code_text(source);
            self.renderer.end_inline_container();
        }
    }
}
