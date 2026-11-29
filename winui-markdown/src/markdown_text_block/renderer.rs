use crate::elements::{FlowDocument, ListItem, Node, Table, TableCell};
use crate::state::State;
use crate::winrt::{FlowDirection, IFrameworkElement, Image, TextAlignment};
use std::rc::{Rc, Weak};
use windows_core::Interface;

pub(crate) struct ListContext {
    ordered: bool,
    next_number: u32,
    delimiter: char,
}

pub(crate) struct WinUIRenderer {
    pub(crate) state: Weak<State>,
    pub(crate) container_stack: Vec<Node>,
    pub(crate) inline_stack: Vec<Node>,
    list_stack: Vec<ListContext>,
    pub(crate) last_image: Option<Image>,
    pub(crate) current_row: i32,
    pub(crate) current_column: i32,
}

impl WinUIRenderer {
    /// The state this renderer belongs to. The state owns the renderer, so the upgrade
    /// cannot fail while the renderer is reachable.
    pub(crate) fn state(&self) -> Rc<State> {
        self.state
            .upgrade()
            .expect("the renderer outlives its state")
    }

    pub fn new(state: &Rc<State>, document: FlowDocument) -> Self {
        Self {
            state: Rc::downgrade(state),
            container_stack: vec![Node::FlowDocument(document)],
            inline_stack: Vec::new(),
            list_stack: Vec::new(),
            last_image: None,
            current_row: 0,
            current_column: 0,
        }
    }

    /// Drops the rendered content.
    ///
    /// The document root stays at the bottom of the container stack: the render that
    /// follows appends into it, so emptying the stack as well would leave the document
    /// without blocks (an empty control, a zero-height layout).
    pub fn reload_document(&mut self) {
        self.inline_stack.clear();
        self.list_stack.clear();
        self.last_image = None;
        self.current_row = 0;
        self.current_column = 0;
        let mut document = None;
        while let Some(node) = self.container_stack.pop() {
            if let Node::FlowDocument(found) = node {
                document = Some(found);
            }
        }
        if let Some(mut document) = document {
            document.reset_flow();
            self.container_stack.push(Node::FlowDocument(document));
        }
        let document = self.state().document();
        if let Some(document) = document {
            document
                .rich_text_block
                .Blocks()
                .and_then(|blocks| blocks.Clear())
                .ok();
        }
    }

    fn flow_document(&self) -> Option<&FlowDocument> {
        match self.container_stack.first() {
            Some(Node::FlowDocument(document)) => Some(document),
            _ => None,
        }
    }

    fn add_child_to_current(&mut self, child: Node) {
        let state = self.state();
        if let Some(top) = self.inline_stack.last_mut() {
            top.add_child(child, &state);
        } else if let Some(top) = self.container_stack.last_mut() {
            top.add_child(child, &state);
        }
    }

    pub(crate) fn begin_block(&mut self, block: Node) {
        let mut block = block;
        block.enter(&self.state());
        self.container_stack.push(block);
        self.inline_stack.clear();
    }

    pub(crate) fn end_block(&mut self) {
        let Some(mut top) = self.container_stack.pop() else {
            return;
        };
        top.leave(&self.state());
        self.add_child_to_current(top);
        self.inline_stack.clear();
    }

    pub(crate) fn begin_inline_container(&mut self, inline: Node) {
        let mut inline = inline;
        inline.enter(&self.state());
        self.inline_stack.push(inline);
    }

    pub(crate) fn end_inline_container(&mut self) {
        let Some(mut top) = self.inline_stack.pop() else {
            return;
        };
        top.leave(&self.state());
        self.add_child_to_current(top);
    }

    /// Drops the top inline container when it is a `Paragraph` that has not received any
    /// content yet. A `Paragraph` contributes its block only when it is closed, so
    /// dropping it removes the empty paragraph from the tree; the display-math block that
    /// replaces it is appended directly to the open block container instead. The answer
    /// is whether a paragraph was dropped (a list item flattens its paragraphs, so there
    /// is nothing to drop there).
    pub(crate) fn abandon_paragraph(&mut self) -> bool {
        if matches!(self.inline_stack.last(), Some(Node::Paragraph(_))) {
            self.inline_stack.pop();
            true
        } else {
            false
        }
    }

    pub(crate) fn flatten_item_paragraph(&mut self) -> bool {
        if !self.inline_stack.is_empty() {
            return false;
        }
        match self.container_stack.last_mut() {
            Some(Node::ListItem(item)) => item.flatten_first_paragraph(),
            _ => false,
        }
    }

    pub(crate) fn add_inline_leaf(&mut self, leaf: Node) {
        self.add_child_to_current(leaf);
    }

    pub(crate) fn track_last_image(&mut self, image: Image) {
        self.last_image = Some(image);
    }

    pub(crate) fn set_last_image_tooltip(&mut self, text: &str) {
        if let Some(image) = self.last_image.take() {
            crate::state::set_image_tooltip(&image, text);
        }
    }

    fn bullet(&self) -> String {
        let Some(context) = self.list_stack.last() else {
            return String::new();
        };
        if context.ordered {
            format!("{}{} ", context.next_number, context.delimiter)
        } else {
            "• ".to_string()
        }
    }

    fn advance_list_number(&mut self) {
        if let Some(context) = self.list_stack.last_mut()
            && context.ordered
        {
            context.next_number += 1;
        }
    }

    pub(crate) fn is_within_hyperlink(&self) -> bool {
        self.inline_stack.iter().any(Node::is_hyperlink)
    }

    pub(crate) fn add_code_text(&mut self, text: &str) -> bool {
        if let Some(top) = self.inline_stack.last_mut()
            && matches!(top, Node::CodeBlock(_))
        {
            top.add_inline_text(text);
            return true;
        }
        false
    }

    pub(crate) fn add_code_text_wide(&mut self, text: &[u16]) -> bool {
        if let Some(top) = self.inline_stack.last_mut()
            && matches!(top, Node::CodeBlock(_))
        {
            top.add_inline_text_wide(text);
            return true;
        }
        false
    }

    pub(crate) fn begin_list(&mut self, ordered: bool, start: u64) {
        self.list_stack.push(ListContext {
            ordered,
            next_number: start.max(1) as u32,
            delimiter: '.',
        });
    }

    pub(crate) fn end_list(&mut self) {
        self.list_stack.pop();
    }

    /// Starts a list item; the answer is whether its block was added (a construction
    /// failure must not close an enclosing block when the item ends).
    pub(crate) fn begin_item(&mut self, task: Option<bool>) -> bool {
        if let Ok(mut item) = ListItem::new(&self.state()) {
            let bullet = self.bullet();
            if !bullet.is_empty() {
                let depth = self.list_stack.len();
                item.set_bullet(depth, &bullet).ok();
            }
            if let Some(checked) = task {
                let mask = if checked { 'x' } else { ' ' } as u16;
                item.set_task_list_mask(mask).ok();
            }
            self.begin_block(Node::ListItem(item));
            true
        } else {
            false
        }
    }

    pub(crate) fn end_item(&mut self, begun: bool) {
        if begun {
            self.end_block();
        }
        self.advance_list_number();
    }

    /// Starts the table block; the answer is whether it was added.
    pub(crate) fn begin_table(&mut self, column_count: i32, row_count: i32) -> bool {
        let begun = if let Ok(table) = Table::new(column_count, row_count, &self.state()) {
            self.begin_block(Node::Table(table));
            true
        } else {
            false
        };
        self.current_row = 0;
        self.current_column = 0;
        begun
    }

    /// Starts a cell block; the answer is whether it was added.
    pub(crate) fn begin_cell(&mut self, alignment: TextAlignment, is_header: bool) -> bool {
        let begun = if let Ok(cell) = TableCell::new(
            alignment,
            is_header,
            self.current_column,
            self.current_row,
            &self.state(),
        ) {
            // The cell container is appended by `Table::add_child` when the cell block
            // closes, after its content has been built. Appending it here as well would
            // add the same element twice (`E_NER_INVALID_OPERATION`).
            self.begin_block(Node::TableCell(cell));
            true
        } else {
            false
        };
        self.current_column += 1;
        begun
    }

    pub(crate) fn default_cell_alignment(&self) -> TextAlignment {
        let right_to_left = self
            .flow_document()
            .and_then(|document| {
                document
                    .rich_text_block
                    .cast::<IFrameworkElement>()
                    .and_then(|element| element.FlowDirection())
                    .ok()
            })
            .map(|direction| direction == FlowDirection::RightToLeft)
            .unwrap_or(false);
        if right_to_left {
            TextAlignment::Right
        } else {
            TextAlignment::Left
        }
    }

    pub(crate) fn base_url(&self) -> String {
        self.state()
            .string(&crate::properties::BASE_URL)
            .map(|url| url.to_string_lossy())
            .unwrap_or_default()
    }

    pub(crate) fn reset(&mut self) {
        self.container_stack.clear();
        self.inline_stack.clear();
        self.list_stack.clear();
        self.last_image = None;
        self.current_row = 0;
        self.current_column = 0;
        let document = self.state().document();
        if let Some(document) = document {
            self.container_stack
                .push(Node::FlowDocument((*document).clone()));
        }
    }

    pub(crate) fn render_wide(&mut self, text: &[u16]) {
        self.reset();
        crate::parse::render_wide(self, text);
    }
}
