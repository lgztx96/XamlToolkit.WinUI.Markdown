//! A paragraph: the block that hosts a markdown paragraph's inlines.

use super::*;

pub(crate) struct Paragraph {
    paragraph: crate::winrt::Paragraph,
    pub(super) block: Block,
}

impl Paragraph {
    pub fn new() -> Result<Self> {
        let paragraph = crate::winrt::Paragraph::new()?;
        let block = paragraph.cast::<Block>()?;
        Ok(Self { paragraph, block })
    }

    pub fn element(&self) -> &crate::winrt::Paragraph {
        &self.paragraph
    }

    pub(super) fn inlines(&self) -> Result<InlineCollection> {
        self.paragraph.Inlines()
    }
}

impl Element for Paragraph {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::Paragraph)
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
        let element = child.text_element();
        if let Some(inline) = element.as_inline() {
            self.inlines()
                .and_then(|inlines| inlines.Append(&inline))
                .ok();
        } else if let Some(child_block) = element.as_block() {
            // A block inside a paragraph is hosted in its own `RichTextBlock`.
            let _ = (|| -> Result<()> {
                let host = RichTextBlock::new()?;
                host.SetTextWrapping(TextWrapping::Wrap)?;
                host.Blocks()?.Append(&child_block)?;
                let container = InlineUIContainer::new()?;
                container.SetChild(&host)?;
                self.inlines()?.Append(&container)?;
                Ok(())
            })();
        }
    }
}
