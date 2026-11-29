use super::*;

pub(crate) struct Heading {
    paragraph: crate::winrt::Paragraph,
    block: Block,
    level: u32,
}

impl Heading {
    pub fn new(level: u32, state: &Rc<State>) -> Result<Self> {
        let paragraph = crate::winrt::Paragraph::new()?;
        let block = paragraph.cast::<Block>()?;
        let _ = (|| -> Result<()> {
            let block_view = paragraph.cast::<IBlock>()?;
            block_view.SetTextAlignment(TextAlignment::Left)?;
            // The theme style supplies the heading sizes. Before that style is applied
            // (XAML sets `Text` during construction, before the setters run), the
            // dependency properties are 0; `FontSize=0` is rejected with E_INVALIDARG.
            let text = paragraph.cast::<ITextElement>()?;
            let size = state.heading_font_size(level);
            if size.is_finite() && size > 0.0 {
                text.SetFontSize(size)?;
            }
            set_foreground(&paragraph, state.heading_foreground(level).as_ref())?;
            let weight = state.heading_font_weight(level);
            if weight.weight > 0 {
                text.SetFontWeight(weight)?;
            }
            // A `Paragraph` is a `Block`, not a `FrameworkElement`: the margin has to be
            // set through `IBlock` (an `IFrameworkElement` cast fails).
            block_view.SetMargin(state.heading_margin(level))?;
            Ok(())
        })();
        Ok(Self {
            paragraph,
            block,
            level,
        })
    }
}

impl Element for Heading {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::Heading(self.level))
    }

    fn block_margin(&self) -> Option<Thickness> {
        self.block.cast::<IBlock>().ok()?.Margin().ok()
    }

    fn set_block_margin(&mut self, margin: Thickness) {
        if let Ok(block) = self.block.cast::<IBlock>() {
            let _ = block.SetMargin(margin);
        }
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        if let Some(inline) = child.text_element().as_inline() {
            self.paragraph
                .Inlines()
                .and_then(|inlines| inlines.Append(&inline))
                .ok();
        }
    }
}
