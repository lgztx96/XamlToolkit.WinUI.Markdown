use super::*;

pub(crate) struct Emphasis {
    span: Span,
    inline: Inline,
    is_bold: bool,
    is_italic: bool,
    is_strike_through: bool,
    is_underline: bool,
    is_subscript: bool,
    is_superscript: bool,
    bold_font_weight: FontWeight,
}

impl Emphasis {
    pub fn new() -> Result<Self> {
        let span = Span::new()?;
        let inline = span.cast::<Inline>()?;
        Ok(Self {
            span,
            inline,
            is_bold: false,
            is_italic: false,
            is_strike_through: false,
            is_underline: false,
            is_subscript: false,
            is_superscript: false,
            bold_font_weight: FontWeights::Bold()?,
        })
    }

    pub fn set_bold(&mut self, weight: Option<FontWeight>) -> Result<()> {
        self.bold_font_weight = weight.unwrap_or(FontWeights::Bold()?);
        self.span
            .cast::<ITextElement>()?
            .SetFontWeight(self.bold_font_weight)?;
        self.is_bold = true;
        Ok(())
    }

    pub fn set_italic(&mut self) -> Result<()> {
        self.span
            .cast::<ITextElement>()?
            .SetFontStyle(FontStyle::Italic)?;
        self.is_italic = true;
        Ok(())
    }

    pub fn set_strike_through(&mut self) -> Result<()> {
        self.set_decorations(true, self.is_underline)?;
        self.is_strike_through = true;
        Ok(())
    }

    pub fn set_underline(&mut self) -> Result<()> {
        self.set_decorations(self.is_strike_through, true)?;
        self.is_underline = true;
        Ok(())
    }

    fn set_decorations(&self, strike_through: bool, underline: bool) -> Result<()> {
        let mut decorations = TextDecorations::None;
        if strike_through {
            decorations |= TextDecorations::Strikethrough;
        }
        if underline {
            decorations |= TextDecorations::Underline;
        }
        self.span
            .cast::<ITextElement>()?
            .SetTextDecorations(decorations)
    }

    pub fn set_subscript(&mut self) -> Result<()> {
        set_typography_variant(&self.span, FontVariants::Subscript)?;
        self.is_subscript = true;
        Ok(())
    }

    pub fn set_superscript(&mut self) -> Result<()> {
        set_typography_variant(&self.span, FontVariants::Superscript)?;
        self.is_superscript = true;
        Ok(())
    }
}

impl Element for Emphasis {
    fn text_element(&self) -> TextElementKind {
        TextElementKind::Inline(self.inline.clone())
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        let _ = (|| -> Result<()> {
            if let Node::Emphasis(inner) = &child {
                if inner.is_bold {
                    self.set_bold(Some(inner.bold_font_weight))?;
                }
                if inner.is_italic {
                    self.set_italic()?;
                }
                if inner.is_strike_through {
                    self.set_strike_through()?;
                }
                if inner.is_underline {
                    self.set_underline()?;
                }
                if inner.is_subscript {
                    self.set_subscript()?;
                }
                if inner.is_superscript {
                    self.set_superscript()?;
                }
                self.span.Inlines()?.Append(&inner.inline.clone())?;
            } else if let Some(inline) = child.text_element().as_inline() {
                self.span.Inlines()?.Append(&inline)?;
            }
            Ok(())
        })();
    }
}
