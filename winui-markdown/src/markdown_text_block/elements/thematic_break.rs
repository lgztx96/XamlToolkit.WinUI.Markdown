use super::*;

pub(crate) struct ThematicBreak {
    block: Block,
    line: Line,
}

impl ThematicBreak {
    pub fn new(state: &Rc<State>) -> Result<Self> {
        let paragraph = crate::winrt::Paragraph::new()?;
        let block = paragraph.cast::<Block>()?;
        let container = InlineUIContainer::new()?;
        let line = Line::new()?;
        let line_shape = line.cast::<IShape>()?;
        line_shape.SetStretch(Stretch::Fill)?;
        line_shape.SetStroke(state.horizontal_rule_brush().as_ref())?;
        line.SetX2(1.0)?;
        line_shape.SetStrokeThickness(state.horizontal_rule_thickness())?;
        line.cast::<IFrameworkElement>()?
            .SetMargin(state.horizontal_rule_margin())?;
        container.SetChild(&line)?;
        paragraph.Inlines()?.Append(&container)?;
        Ok(Self { block, line })
    }
}

impl Element for ThematicBreak {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::Rule)
    }

    fn block_margin(&self) -> Option<Thickness> {
        self.line.cast::<IFrameworkElement>().ok()?.Margin().ok()
    }

    fn set_block_margin(&mut self, margin: Thickness) {
        if let Ok(element) = self.line.cast::<IFrameworkElement>() {
            let _ = element.SetMargin(margin);
        }
    }
}
