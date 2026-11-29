use super::*;
use crate::math;
use ratex_types::math_style::MathStyle;

/// Converts the theme's XAML colour to the engine's RGBA (`ratex_types::Color`).
fn math_color(color: Color) -> ratex_types::color::Color {
    ratex_types::color::Color::new(
        color.r as f32 / 255.0,
        color.g as f32 / 255.0,
        color.b as f32 / 255.0,
        color.a as f32 / 255.0,
    )
}

/// Inline math (`$...$`): an `InlineUIContainer` hosting the formula's image, the same
/// shape as [`InlineCodeBox`], so it flows with the paragraph text.
pub(crate) struct InlineMath {
    inline: Inline,
}

impl InlineMath {
    /// Lays `tex` out at the control's font size and text colour, then starts its
    /// rasterization on the render pool. The error is the reason the formula could not be
    /// laid out; the parser falls back to inline code. The element itself
    /// starts with an empty image that already has the formula's layout size and baseline,
    /// so the line does not move when the bitmap is filled in later.
    pub fn new(tex: &str, state: &Rc<State>) -> std::result::Result<Self, String> {
        let color = state
            .text_color()
            .map_err(|error| format!("text colour: {error:?}"))?;
        let layout = math::layout(tex, state.font_size(), math_color(color), MathStyle::Text)?;
        let (width, height, depth) = (layout.width, layout.height, layout.depth);
        let image =
            empty_png_image(Some((width, height))).map_err(|error| format!("image: {error:?}"))?;

        // `InlineUIContainer` aligns the child's bottom edge with the text baseline;
        // moving the image down by the formula's depth puts the formula's own baseline
        // there instead, so fractions and subscripts sit correctly in the line. A
        // render-only translation: layout keeps the image's full height. The fit pass
        // rescales it with the image.
        translate_y(&image, depth).map_err(|error| error.to_string())?;

        let container = InlineUIContainer::new().map_err(|error| error.to_string())?;
        container
            .SetChild(&image)
            .map_err(|error| error.to_string())?;
        let inline = container
            .cast::<Inline>()
            .map_err(|error| error.to_string())?;

        spawn_image_render(&image, state, Some(depth), move || {
            layout.render().map(|raster| RasterOutput {
                png: raster.png,
                width: raster.width,
                height: raster.height,
            })
        });
        Ok(Self { inline })
    }
}

impl Element for InlineMath {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }
}

/// Display math (`$$...$$`): a centred paragraph holding the (larger) formula image. It
/// is a block, so the document can centre it across the control's width rather than
/// inside a line of text.
pub(crate) struct DisplayMath {
    block: Block,
}

impl DisplayMath {
    /// Lays `tex` out at [`math::DISPLAY_SCALE`] times the control's font size, in the
    /// theme's text colour, and starts its rasterization on the render pool. Layout errors
    /// are handled by the parser like inline math's (the event falls back to the old
    /// code-block rendering); the image is empty until the pool fills it.
    pub fn new(tex: &str, state: &Rc<State>) -> std::result::Result<Self, String> {
        let color = state
            .text_color()
            .map_err(|error| format!("text colour: {error:?}"))?;
        let layout = math::layout(
            tex,
            state.font_size() * math::DISPLAY_SCALE,
            math_color(color),
            MathStyle::Display,
        )?;
        let (width, height) = (layout.width, layout.height);
        let image =
            empty_png_image(Some((width, height))).map_err(|error| format!("image: {error:?}"))?;

        let paragraph = super::Paragraph::new().map_err(|error| format!("paragraph: {error:?}"))?;
        let paragraph_block = paragraph
            .element()
            .cast::<IBlock>()
            .map_err(|error| format!("paragraph block: {error:?}"))?;
        // Left-aligned like every other block - an image paragraph, a table, a quote: the
        // control does not centre content of its own accord (`MarkdownTextBlock` leaves that
        // to the host's layout).
        paragraph_block
            .SetTextAlignment(TextAlignment::Left)
            .map_err(|error| format!("paragraph alignment: {error:?}"))?;
        // `Block` is a `DependencyObject`, not a `FrameworkElement`, so `Margin` comes from
        // `IBlock` (an `IFrameworkElement` cast fails on every block).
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

        spawn_image_render(&image, state, None, move || {
            layout.render().map(|raster| RasterOutput {
                png: raster.png,
                width: raster.width,
                height: raster.height,
            })
        });
        Ok(Self {
            block: paragraph.block.clone(),
        })
    }
}

impl Element for DisplayMath {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::Math)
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
