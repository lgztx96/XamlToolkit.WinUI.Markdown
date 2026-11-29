use super::*;

pub(crate) struct LineBreak {
    inline: Inline,
}

impl LineBreak {
    pub fn new() -> Result<Self> {
        let line_break = crate::winrt::LineBreak::new()?;
        Ok(Self {
            inline: line_break.cast::<Inline>()?,
        })
    }
}

impl Element for LineBreak {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }
}
