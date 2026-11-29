use super::*;
use std::rc::Weak;

pub(crate) struct ListItem {
    paragraph: crate::winrt::Paragraph,
    block: Block,
    rich_text_block: RichTextBlock,
    state: Weak<State>,
    /// Whether the item's first paragraph has been flattened into the bullet paragraph.
    /// Further paragraphs of the same item are real blocks (a loose item stays readable).
    flattened: bool,
    /// Margin bookkeeping for the blocks inside `rich_text_block`. Nested list items are
    /// hosted here, so they need the same adjacent-margin collapsing as the root flow.
    last_kind: Option<BlockKind>,
    last_bottom: f64,
    last_block: Option<Block>,
}

impl ListItem {
    pub fn new(state: &Rc<State>) -> Result<Self> {
        let paragraph = crate::winrt::Paragraph::new()?;
        let block = paragraph.cast::<Block>()?;
        Ok(Self {
            paragraph,
            block,
            rich_text_block: RichTextBlock::new()?,
            state: Rc::downgrade(state),
            flattened: false,
            last_kind: None,
            last_bottom: 0.0,
            last_block: None,
        })
    }

    pub fn flatten_first_paragraph(&mut self) -> bool {
        if self.flattened {
            return false;
        }
        self.flattened = true;
        true
    }

    pub fn set_bullet(&mut self, depth: usize, bullet: &str) -> Result<()> {
        let Some(state) = self.state.upgrade() else {
            return Ok(());
        };
        if state.line_height() > 0.0 {
            self.paragraph
                .cast::<IBlock>()?
                .SetLineHeight(state.line_height())?;
        }
        let bullet_spacing = state.list_bullet_spacing();
        // Negative spacing has no meaning; clamp it instead of failing the render.
        let bullet_spacing = bullet_spacing.max(0.0);
        let mut text = String::from(bullet);
        text.extend(std::iter::repeat_n(' ', bullet_spacing as usize));
        let bullet_run = run(&text)?;
        self.paragraph.Inlines()?.Append(&bullet_run)?;

        let mut margin = state.paragraph_margin();
        // Nested items are hosted inside their parent item's content RichTextBlock,
        // whose origin is already the parent's text column. One gutter per level is
        // therefore enough; the nesting itself accumulates the rest.
        if depth > 1 {
            margin.left += state.list_gutter_width().max(0.0);
        }
        // The item's paragraph is a `Block`, not a `FrameworkElement`: the margin has to
        // be set through `IBlock` (an `IFrameworkElement` cast fails).
        self.paragraph.cast::<IBlock>()?.SetMargin(margin)?;
        Ok(())
    }

    pub fn set_task_list_mask(&mut self, mask: u16) -> Result<()> {
        let check_box = TaskCheckBox::new(char::from_u32(mask as u32).unwrap_or(' '))?;
        if let Some(inline) = check_box.text_element().as_inline() {
            append_inline(&self.paragraph.Inlines()?, &inline)?;
        }
        let spacing_run = run(" ")?;
        self.paragraph.Inlines()?.Append(&spacing_run)?;
        Ok(())
    }
}

impl Element for ListItem {
    fn enter(&mut self, _state: &Rc<State>) {
        let _ = (|| -> Result<()> {
            self.rich_text_block.SetTextWrapping(TextWrapping::Wrap)?;
            let container = InlineUIContainer::new()?;
            container.SetChild(&self.rich_text_block)?;
            self.paragraph.Inlines()?.Append(&container)?;
            Ok(())
        })();
    }

    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::ListItem)
    }

    fn block_margin(&self) -> Option<Thickness> {
        self.block.cast::<IBlock>().ok()?.Margin().ok()
    }

    fn set_block_margin(&mut self, margin: Thickness) {
        if let Ok(block) = self.block.cast::<IBlock>() {
            let _ = block.SetMargin(margin);
        }
    }

    fn add_child(&mut self, mut child: Node, _state: &Rc<State>) {
        let element = child.text_element();
        if let Some(inline) = element.as_inline() {
            let _ = (|| -> Result<()> {
                let blocks = self.rich_text_block.Blocks()?;
                let size = blocks.Size()?;
                let paragraph = if size == 0 {
                    None
                } else {
                    blocks
                        .GetAt(size - 1)
                        .ok()
                        .and_then(|last| last.cast::<crate::winrt::Paragraph>().ok())
                };
                let paragraph = match paragraph {
                    Some(paragraph) => paragraph,
                    None => {
                        // The last child can be a nested list/table/code block; start a
                        // fresh paragraph instead of dropping the inline text.
                        let paragraph = crate::winrt::Paragraph::new()?;
                        blocks.Append(&paragraph)?;
                        paragraph
                    }
                };
                paragraph.Inlines()?.Append(&inline)?;
                self.last_kind = Some(BlockKind::Paragraph);
                self.last_bottom = 0.0;
                self.last_block = paragraph.cast::<Block>().ok();
                Ok(())
            })();
        } else if let Some(child_block) = element.as_block() {
            if let (Some(kind), Some(mut margin)) = (child.block_kind(), child.block_margin()) {
                if self.last_kind == Some(kind) {
                    margin.top = super::flow_document::collapsed_top(self.last_bottom, margin.top);
                    child.set_block_margin(margin);
                } else if self.last_kind.is_none() {
                    // Match the original renderer: a container's first block does not
                    // contribute a top margin.
                    margin.top = 0.0;
                    child.set_block_margin(margin);
                }
                self.last_kind = Some(kind);
                self.last_bottom = margin.bottom.max(0.0);
            } else {
                self.last_kind = None;
                self.last_bottom = 0.0;
            }
            self.last_block = Some(child_block.clone());
            self.rich_text_block
                .Blocks()
                .and_then(|blocks| blocks.Append(&child_block))
                .ok();
        }
    }

    fn leave(&mut self, _state: &Rc<State>) {
        // The outer bullet paragraph owns the item's bottom spacing. Drop the content
        // block's trailing margin so a nested list does not add a second gap before the
        // next top-level item.
        let Some(block) = self.last_block.take() else {
            return;
        };
        let Ok(block) = block.cast::<IBlock>() else {
            return;
        };
        let Ok(mut margin) = block.Margin() else {
            return;
        };
        margin.bottom = 0.0;
        let _ = block.SetMargin(margin);
    }
}
