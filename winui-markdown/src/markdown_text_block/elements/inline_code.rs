use super::*;

pub(crate) struct InlineCode {
    span: Span,
    inline: Inline,
}

impl InlineCode {
    pub fn new(state: &Rc<State>) -> Result<Self> {
        let span = Span::new()?;
        set_foreground(&span, state.inline_code_foreground().as_ref())?;
        span.cast::<ITextElement>()?
            .SetFontWeight(state.inline_code_font_weight())?;
        let inline = span.cast::<Inline>()?;
        Ok(Self { span, inline })
    }
}

impl Element for InlineCode {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        if let Some(inline) = child.text_element().as_inline() {
            self.span
                .Inlines()
                .and_then(|inlines| inlines.Append(&inline))
                .ok();
        }
    }
}

pub(crate) struct InlineCodeBox {
    inline: Inline,
    text_block: TextBlock,
}

impl InlineCodeBox {
    pub fn new(state: &Rc<State>) -> Result<Self> {
        let inline_container = InlineUIContainer::new()?;
        let text_block = TextBlock::new()?;
        let _ = (|| -> Result<()> {
            let border = Border::new()?;
            border
                .cast::<IFrameworkElement>()?
                .SetVerticalAlignment(VerticalAlignment::Bottom)?;
            border.SetBackground(state.inline_code_background().as_ref())?;
            border.SetBorderBrush(state.inline_code_border_brush().as_ref())?;
            border.SetBorderThickness(state.inline_code_border_thickness())?;
            border.SetCornerRadius(state.inline_code_corner_radius())?;
            border.SetPadding(state.inline_code_padding())?;
            translate_y(&border, 4.0)?;

            text_block.SetForeground(state.inline_code_foreground().as_ref())?;
            text_block.SetFontWeight(state.inline_code_font_weight())?;
            text_block.SetIsTextSelectionEnabled(state.is_text_selection_enabled())?;
            border.SetChild(&text_block)?;
            inline_container.SetChild(&border)?;
            Ok(())
        })();
        let inline = inline_container.cast::<Inline>()?;
        Ok(Self { inline, text_block })
    }
}

impl Element for InlineCodeBox {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        if let Some(inline) = child.text_element().as_inline() {
            self.text_block
                .Inlines()
                .and_then(|inlines| inlines.Append(&inline))
                .ok();
        }
    }
}
