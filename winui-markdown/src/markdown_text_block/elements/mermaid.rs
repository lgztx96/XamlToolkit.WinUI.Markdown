use super::*;

/// A Mermaid diagram (a ```` ```mermaid ```` fence): a left-aligned paragraph hosting the
/// rasterized diagram, the same block shape as [`DisplayMath`].
///
/// The image is merman's PNG at its intrinsic (or `ImageMaxWidth`/`ImageMaxHeight`-capped)
/// size, rendered at [`crate::mermaid::SUPERSAMPLE`] and laid out at `pixel size /
/// SUPERSAMPLE`; see [`crate::mermaid`] for the sizing and threading rationale.
pub(crate) struct MermaidDiagram {
    block: Block,
}

impl MermaidDiagram {
    /// Builds the block with an empty image and starts merman's render on the Windows
    /// thread pool. The image stays empty until the dispatcher applies the PNG; a diagram
    /// is a block, so its late size change only reflows the paragraph (see
    /// [`crate::mermaid`]). The error here is only a synchronous build failure (the
    /// paragraph or image could not be created); the parser falls back to
    /// the fence's code block. Render failures happen later, on the pool, and leave the placeholder empty
    /// by [`spawn_image_render`] without touching the already-built tree.
    pub fn new(source: &str, state: &Rc<State>) -> std::result::Result<Self, String> {
        let is_dark = state.is_dark_theme();
        let max_width = state.image_max_width();
        let max_height = state.image_max_height();
        let image = empty_png_image(None).map_err(|error| format!("image: {error:?}"))?;

        let paragraph = super::Paragraph::new().map_err(|error| format!("paragraph: {error:?}"))?;
        let paragraph_block = paragraph
            .element()
            .cast::<IBlock>()
            .map_err(|error| format!("paragraph block: {error:?}"))?;
        // Left-aligned like every other block: the control does not centre content of its
        // own accord (`MarkdownTextBlock` leaves that to the host's layout).
        paragraph_block
            .SetTextAlignment(TextAlignment::Left)
            .map_err(|error| format!("paragraph alignment: {error:?}"))?;
        paragraph_block
            .SetMargin(state.paragraph_margin())
            .map_err(|error| format!("paragraph margin: {error:?}"))?;
        let container =
            InlineUIContainer::new().map_err(|error| format!("container: {error:?}"))?;
        container
            .SetChild(&image)
            .map_err(|error| format!("container child: {error:?}"))?;
        paragraph
            .inlines()
            .and_then(|inlines| inlines.Append(&container))
            .map_err(|error| format!("paragraph inlines: {error:?}"))?;

        let render_source = source.to_string();
        spawn_image_render(&image, state, None, move || {
            crate::mermaid::rasterize(&render_source, is_dark, max_width, max_height).map(
                |raster| RasterOutput {
                    png: raster.png,
                    width: raster.width,
                    height: raster.height,
                },
            )
        });
        Ok(Self {
            block: paragraph.block.clone(),
        })
    }
}

impl Element for MermaidDiagram {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::Mermaid)
    }

    fn block_margin(&self) -> Option<Thickness> {
        self.block.cast::<IBlock>().ok()?.Margin().ok()
    }

    fn set_block_margin(&mut self, margin: Thickness) {
        if let Ok(block) = self.block.cast::<IBlock>() {
            let _ = block.SetMargin(margin);
        }
    }
}
