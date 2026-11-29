use super::*;

#[derive(Clone)]
pub(crate) struct FlowDocument {
    pub rich_text_block: RichTextBlock,
    last_kind: Option<BlockKind>,
    last_bottom: f64,
}

impl FlowDocument {
    pub fn new() -> Result<Self> {
        Ok(Self {
            rich_text_block: RichTextBlock::new()?,
            last_kind: None,
            last_bottom: 0.0,
        })
    }

    /// Forgets the previous block before a re-render, so the new first block does not
    /// collapse its margin against the old document's last one.
    pub fn reset_flow(&mut self) {
        self.last_kind = None;
        self.last_bottom = 0.0;
    }
}

impl Element for FlowDocument {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::None
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        let mut child = child;
        // XAML stacks adjacent margins. When two blocks of the same kind meet, keep the
        // larger of the previous bottom and this top margin instead of adding both, the
        // same collapse the Direct2D layout applies.
        if let (Some(kind), Some(mut margin)) = (child.block_kind(), child.block_margin()) {
            let previous_bottom = self.last_bottom;
            if self.last_kind == Some(kind) {
                margin.top = collapsed_top(previous_bottom, margin.top);
                child.set_block_margin(margin);
            }
            self.last_kind = Some(kind);
            self.last_bottom = margin.bottom.max(0.0);
        } else {
            self.last_kind = None;
            self.last_bottom = 0.0;
        }
        let element = child.text_element();
        if let Some(block) = element.as_block() {
            self.rich_text_block
                .Blocks()
                .and_then(|blocks| blocks.Append(&block))
                .ok();
        } else if let Some(inline) = element.as_inline() {
            // An inline that is not inside a paragraph gets one of its own.
            let _ = (|| -> Result<()> {
                let paragraph = super::Paragraph::new()?;
                paragraph.inlines()?.Append(&inline)?;
                self.rich_text_block.Blocks()?.Append(&paragraph.block)?;
                Ok(())
            })();
        }
    }
}

/// The top margin that makes two stacked margins collapse to their maximum: XAML would
/// otherwise use `previous_bottom + top`.
pub(super) fn collapsed_top(previous_bottom: f64, top: f64) -> f64 {
    (top.max(previous_bottom) - previous_bottom).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::collapsed_top;

    #[test]
    fn same_type_margins_collapse_to_the_larger_one() {
        // The usual repeated block (8 bottom, 8 top) keeps one 8 DIP gap, not 16.
        assert_eq!(collapsed_top(8.0, 8.0), 0.0);
        // The larger top margin wins, and the sum is the collapsed gap.
        assert_eq!(collapsed_top(8.0, 12.0), 4.0);
        assert_eq!(collapsed_top(12.0, 8.0), 0.0);
        // A block without a bottom margin keeps its full top margin.
        assert_eq!(collapsed_top(0.0, 16.0), 16.0);
    }
}
