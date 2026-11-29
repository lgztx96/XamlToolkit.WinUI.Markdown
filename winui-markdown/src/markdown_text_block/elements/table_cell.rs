use super::*;

pub(crate) struct TableCell {
    block: Block,
    flow_document: FlowDocument,
    container: Grid,
    column_index: i32,
    row_index: i32,
}

impl TableCell {
    pub fn new(
        text_alignment: TextAlignment,
        is_header: bool,
        column_index: i32,
        row_index: i32,
        state: &Rc<State>,
    ) -> Result<Self> {
        let paragraph = crate::winrt::Paragraph::new()?;
        let block = paragraph.cast::<Block>()?;
        let flow_document = FlowDocument::new()?;
        let container = Grid::new()?;

        flow_document
            .rich_text_block
            .SetTextWrapping(TextWrapping::Wrap)?;
        flow_document
            .rich_text_block
            .SetTextAlignment(text_alignment)?;
        flow_document
            .rich_text_block
            .SetHorizontalTextAlignment(text_alignment)?;
        let horizontal = match text_alignment {
            TextAlignment::Center => HorizontalAlignment::Center,
            TextAlignment::Right => HorizontalAlignment::Right,
            _ => HorizontalAlignment::Left,
        };
        flow_document
            .rich_text_block
            .cast::<IFrameworkElement>()?
            .SetHorizontalAlignment(horizontal)?;
        // Match browser tables: a cell's content is centred in the row, so a short cell
        // (for example one containing only inline code) does not stick to the top when a
        // neighbouring cell wraps.
        flow_document
            .rich_text_block
            .cast::<IFrameworkElement>()?
            .SetVerticalAlignment(VerticalAlignment::Center)?;

        container.SetPadding(state.table_cell_padding())?;
        if is_header {
            flow_document
                .rich_text_block
                .SetFontWeight(FontWeights::Bold()?)?;
        }
        container
            .cast::<IPanel>()?
            .Children()?
            .Append(&flow_document.rich_text_block)?;

        Ok(Self {
            block,
            flow_document,
            container,
            column_index,
            row_index,
        })
    }

    pub fn container(&self) -> &Grid {
        &self.container
    }

    pub fn column_index(&self) -> i32 {
        self.column_index
    }

    pub fn row_index(&self) -> i32 {
        self.row_index
    }
}

impl Element for TableCell {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }
    fn add_child(&mut self, child: Node, state: &Rc<State>) {
        self.flow_document.add_child(child, state);
    }
}
