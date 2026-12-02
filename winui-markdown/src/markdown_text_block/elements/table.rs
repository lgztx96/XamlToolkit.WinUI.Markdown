//! composed [`TableElement`](super::table_ui_element::TableElement).

use super::table_ui_element::TableElement;
use super::*;

pub(crate) struct Table {
    block: Block,
    table_element: TableElement,
}

impl Table {
    pub fn new(column_count: i32, row_count: i32, state: &Rc<State>) -> Result<Self> {
        let paragraph = crate::winrt::Paragraph::new()?;
        let block = paragraph.cast::<Block>()?;
        let table_element = TableElement::new(column_count, row_count, state)?;
        let inline_container = InlineUIContainer::new()?;
        inline_container.SetChild(table_element.panel())?;
        paragraph.Inlines()?.Append(&inline_container)?;
        Ok(Self {
            block,
            table_element,
        })
    }
}

impl Element for Table {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::Table)
    }

    fn block_margin(&self) -> Option<Thickness> {
        self.table_element
            .panel()
            .cast::<IFrameworkElement>()
            .ok()?
            .Margin()
            .ok()
    }

    fn set_block_margin(&mut self, margin: Thickness) {
        if let Ok(element) = self.table_element.panel().cast::<IFrameworkElement>() {
            let _ = element.SetMargin(margin);
        }
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        if let Node::TableCell(cell) = &child {
            let _ = (|| -> Result<()> {
                let container = cell.container();
                grid_set_column(&container.cast::<FrameworkElement>()?, cell.column_index())?;
                grid_set_row(&container.cast::<FrameworkElement>()?, cell.row_index())?;
                grid_set_column_span(&container.cast::<FrameworkElement>()?, 1)?;
                grid_set_row_span(&container.cast::<FrameworkElement>()?, 1)?;
                self.table_element
                    .panel()
                    .cast::<IPanel>()?
                    .Children()?
                    .Append(container)?;
                Ok(())
            })();
        }
    }
}
