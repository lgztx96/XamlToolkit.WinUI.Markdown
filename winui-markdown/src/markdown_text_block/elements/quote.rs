use super::*;

pub(crate) struct Quote {
    block: Block,
    flow_document: FlowDocument,
    grid: Grid,
}

impl Quote {
    pub fn new(state: &Rc<State>) -> Result<Self> {
        let paragraph = crate::winrt::Paragraph::new()?;
        let block = paragraph.cast::<Block>()?;
        let flow_document = FlowDocument::new()?;
        let grid = Grid::new()?;
        let setup = (|| -> Result<()> {
            let inline_container = InlineUIContainer::new()?;
            for _ in 0..2 {
                let column = ColumnDefinition::new()?;
                column.SetWidth(GridLength {
                    value: 1.0,
                    grid_unit_type: GridUnitType::Auto,
                })?;
                grid.ColumnDefinitions()?.Append(&column)?;
            }

            let bar = Grid::new()?;
            let thickness = state.quote_border_thickness();
            let bar_width = if thickness.left > 0.0 {
                thickness.left
            } else {
                4.0
            };
            let element = bar.cast::<IFrameworkElement>()?;
            element.SetWidth(bar_width)?;
            bar.cast::<IPanel>()?
                .SetBackground(state.quote_border_brush().as_ref())?;
            grid_set_column(&bar.cast::<FrameworkElement>()?, 0)?;
            element.SetVerticalAlignment(VerticalAlignment::Stretch)?;
            element.SetMargin(state.quote_bar_margin())?;
            let grid_panel = grid.cast::<IPanel>()?;
            grid_panel.Children()?.Append(&bar)?;

            let right_grid = Grid::new()?;
            right_grid.SetPadding(state.quote_padding())?;
            let right_grid_panel = right_grid.cast::<IPanel>()?;
            right_grid_panel.SetBackground(state.quote_background().as_ref())?;
            right_grid.SetCornerRadius(state.quote_corner_radius())?;
            right_grid_panel
                .Children()?
                .Append(&flow_document.rich_text_block)?;

            if let Some(brush) = state.quote_foreground() {
                flow_document.rich_text_block.SetForeground(&brush)?;
            }

            grid_set_column(&right_grid.cast::<FrameworkElement>()?, 1)?;
            grid_panel.Children()?.Append(&right_grid)?;
            let element = grid.cast::<IFrameworkElement>()?;
            element.SetMargin(state.quote_margin())?;

            inline_container.SetChild(&grid)?;
            paragraph.Inlines()?.Append(&inline_container)?;
            Ok(())
        })();
        setup?;
        Ok(Self {
            block,
            flow_document,
            grid,
        })
    }
}

impl Element for Quote {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::Quote)
    }

    fn block_margin(&self) -> Option<Thickness> {
        self.grid.cast::<IFrameworkElement>().ok()?.Margin().ok()
    }

    fn set_block_margin(&mut self, margin: Thickness) {
        if let Ok(element) = self.grid.cast::<IFrameworkElement>() {
            let _ = element.SetMargin(margin);
        }
    }

    fn add_child(&mut self, child: Node, state: &Rc<State>) {
        self.flow_document.add_child(child, state);
    }
}
