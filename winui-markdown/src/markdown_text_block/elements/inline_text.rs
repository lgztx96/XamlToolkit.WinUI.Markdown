use super::*;

pub(crate) struct InlineText {
    run: Run,
    inline: Inline,
}

impl InlineText {
    pub fn new(text: &str) -> Result<Self> {
        Self::from_run(run(text)?)
    }

    pub fn new_wide(text: &[u16]) -> Result<Self> {
        Self::from_run(run_wide(text)?)
    }

    fn from_run(run: Run) -> Result<Self> {
        let inline = run.cast::<Inline>()?;
        Ok(Self { run, inline })
    }

    pub fn run(&self) -> Run {
        self.run.clone()
    }
}

impl Element for InlineText {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }
}
