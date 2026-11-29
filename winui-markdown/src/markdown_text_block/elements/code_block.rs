use super::*;
use crate::{
    highlight::{self, FontStyle as HighlightFontStyle, HighlightedToken},
    winrt::{Block, TextBlock},
};

pub(crate) struct CodeBlock {
    paragraph: crate::winrt::Paragraph,
    block: Block,
    text_block: TextBlock,
    border: Option<Border>,
    language: String,
    source_code: Vec<u16>,
    is_dark_mode: bool,
}

impl CodeBlock {
    pub fn new(language: &str, state: &Rc<State>) -> Result<Self> {
        // `ActualTheme`, not the app-level requested theme: hosts theme the tree by
        // setting `ElementTheme` on a root element, and that never touches the app theme.
        let is_dark_mode = state.is_dark_theme();
        let paragraph = crate::winrt::Paragraph::new()?;
        let block = paragraph.cast::<Block>()?;
        Ok(Self {
            paragraph,
            block,
            text_block: TextBlock::new()?,
            border: None,
            language: language.to_lowercase(),
            source_code: Vec::new(),
            is_dark_mode,
        })
    }

    pub fn add_inline_text(&mut self, text: &str) {
        self.source_code.extend(text.encode_utf16());
    }

    pub fn add_inline_text_wide(&mut self, text: &[u16]) {
        self.source_code.extend_from_slice(text);
    }
}

impl Element for CodeBlock {
    fn enter(&mut self, state: &Rc<State>) {
        let _ = (|| -> Result<()> {
            let outer = InlineUIContainer::new()?;
            let border = Border::new()?;
            border.SetBorderBrush(state.code_block_border_brush().as_ref())?;
            border.SetBorderThickness(state.code_block_border_thickness())?;
            border.SetPadding(state.code_block_padding())?;
            border
                .cast::<IFrameworkElement>()?
                .SetMargin(state.code_block_margin())?;
            border.SetCornerRadius(state.code_block_corner_radius())?;

            self.text_block
                .SetIsTextSelectionEnabled(state.is_text_selection_enabled())?;
            self.text_block
                .cast::<IFrameworkElement>()?
                .SetFlowDirection(FlowDirection::LeftToRight)?;
            if let Some(font_family) = state.code_block_font_family() {
                self.text_block.SetFontFamily(&font_family)?;
            }
            // Only a fallback: every highlighted span sets its own theme foreground on
            // its `Run`, so this colour shows through just for the gaps between tokens.
            self.text_block
                .SetForeground(state.code_block_foreground().as_ref())?;
            self.text_block.SetTextWrapping(TextWrapping::Wrap)?;

            border.SetChild(&self.text_block)?;
            self.border = Some(border.clone());
            outer.SetChild(&border)?;
            self.paragraph.Inlines()?.Append(&outer)?;
            Ok(())
        })();
    }

    fn leave(&mut self, state: &Rc<State>) {
        let _ = (|| -> Result<()> {
            let mut source_code = String::from_utf16_lossy(&self.source_code);
            if source_code.trim().is_empty() {
                return Ok(());
            }
            if source_code.ends_with('\n') {
                source_code.pop();
            }

            let language = self.language.clone();
            let Some(tokens) = highlight::highlight(&language, &source_code, self.is_dark_mode)
            else {
                self.text_block.SetText(&source_code)?;
                return Ok(());
            };

            // The highlighter checked that the source fits a `u32`, and the tokens carry
            // byte offsets into it: fold them into one run per maximal styled stretch, so
            // contiguous tokens with the same look share a XAML object instead of each
            // getting one. A range that is not on character boundaries is skipped rather
            // than panicking in the UI thread.
            let runs = plan_runs(&tokens, source_code.len() as u32);
            let inlines = self.text_block.Inlines()?;
            for span in runs {
                let Some(snippet) = source_code.get(span.start as usize..span.end as usize) else {
                    continue;
                };
                let snippet = run(snippet)?;
                if let Some(color) = span.color {
                    // One brush per distinct colour on the state, shared by every token
                    // of that colour - not a new `SolidColorBrush` per token.
                    let brush = state.highlight_brush(color)?.cast::<Brush>()?;
                    set_foreground(&snippet, Some(&brush))?;
                }
                apply_font_style(&snippet, span.font_style)?;
                inlines.Append(&snippet)?;
            }
            Ok(())
        })();
    }

    fn text_element(&self) -> TextElementKind {
        TextElementKind::Block(self.block.clone())
    }

    fn block_kind(&self) -> Option<BlockKind> {
        Some(BlockKind::Code)
    }

    fn block_margin(&self) -> Option<Thickness> {
        self.border
            .as_ref()?
            .cast::<IFrameworkElement>()
            .ok()?
            .Margin()
            .ok()
    }

    fn set_block_margin(&mut self, margin: Thickness) {
        if let Some(border) = &self.border
            && let Ok(element) = border.cast::<IFrameworkElement>()
        {
            let _ = element.SetMargin(margin);
        }
    }

    fn add_child(&mut self, child: Node, _state: &Rc<State>) {
        if let Some(TextElementKind::Inline(inline)) = Some(child.text_element())
            && let Ok(run) = inline.cast::<Run>()
            && let Ok(text) = run.Text()
        {
            self.source_code.extend(text.encode_utf16());
        }
    }
}

/// One `Run` the code block will append: a byte range of the source and the styling the
/// theme gave it. `None` marks a span no token covered (a line separator, for example) or a
/// colour that could not be converted; such a run inherits the block's code-block
/// foreground.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RunSpan {
    start: u32,
    end: u32,
    color: Option<u32>,
    font_style: HighlightFontStyle,
}

/// Folds the highlighter's tokens into the `Run`s to create.
///
/// Tokens are contiguous slices of the source (the highlighter only leaves the line
/// separators out), so adjacent pieces that share colour *and* font style can share one
/// `Run`; anything the tokens do not cover is a plain segment. Doing this once, as a
/// pure range fold, means one XAML `Run` per maximal styled stretch; a newline between
/// two plain tokens joins them too.
fn plan_runs(tokens: &[HighlightedToken], source_len: u32) -> Vec<RunSpan> {
    let mut runs = Vec::with_capacity(tokens.len());
    let mut position = 0u32;
    for token in tokens {
        let end = token.start.saturating_add(token.length).min(source_len);
        let start = token.start.max(position);
        if start > position {
            push_run(&mut runs, position, start, None, HighlightFontStyle::NONE);
        }
        if end > start {
            push_run(&mut runs, start, end, token.color, token.font_style);
        }
        position = position.max(end);
    }
    if position < source_len {
        push_run(
            &mut runs,
            position,
            source_len,
            None,
            HighlightFontStyle::NONE,
        );
    }
    runs
}

/// Appends a span, merging it into the previous one when they touch and share both
/// colour and style.
fn push_run(
    runs: &mut Vec<RunSpan>,
    start: u32,
    end: u32,
    color: Option<u32>,
    font_style: HighlightFontStyle,
) {
    if end <= start {
        return;
    }
    if let Some(last) = runs.last_mut()
        && last.end == start
        && last.color == color
        && last.font_style == font_style
    {
        last.end = end;
        return;
    }
    runs.push(RunSpan {
        start,
        end,
        color,
        font_style,
    });
}

/// Puts a token's theme font attributes on its run: `FontWeights::Bold` for bold,
/// `FontStyle::Italic` for italic, and `TextDecorations` for underline/strikethrough.
///
/// Code bold deliberately does not go through the control's `BoldFontWeight` dependency
/// property: that one styles markdown `**bold**` and can be set lighter (WinUI's default
/// emphasis is 600), while a theme asking for bold in code means a visibly heavier face
/// next to regular code. The canonical 700 is that face, independent of the DP.
fn apply_font_style(run: &Run, style: HighlightFontStyle) -> Result<()> {
    if style.is_empty() {
        return Ok(());
    }
    let element = run.cast::<ITextElement>()?;
    if style.contains(HighlightFontStyle::BOLD) {
        element.SetFontWeight(FontWeights::Bold()?)?;
    }
    if style.contains(HighlightFontStyle::ITALIC) {
        element.SetFontStyle(FontStyle::Italic)?;
    }
    let mut decorations = TextDecorations::None;
    if style.contains(HighlightFontStyle::UNDERLINE) {
        decorations |= TextDecorations::Underline;
    }
    if style.contains(HighlightFontStyle::STRIKETHROUGH) {
        decorations |= TextDecorations::Strikethrough;
    }
    if decorations != TextDecorations::None {
        element.SetTextDecorations(decorations)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::FontStyle;

    fn token(
        start: u32,
        length: u32,
        color: Option<u32>,
        font_style: FontStyle,
    ) -> HighlightedToken {
        HighlightedToken {
            start,
            length,
            color,
            font_style,
        }
    }

    /// Contiguous tokens with the same colour and style share one run; a style or colour
    /// change starts a new one.
    #[test]
    fn adjacent_tokens_with_the_same_style_become_one_run() {
        let tokens = [
            token(0, 2, Some(0xFFFF_0000), FontStyle::BOLD),
            token(2, 3, Some(0xFFFF_0000), FontStyle::BOLD),
            token(5, 1, Some(0xFFFF_0000), FontStyle::NONE),
            token(6, 1, Some(0xFF00_0000), FontStyle::NONE),
        ];
        assert_eq!(
            plan_runs(&tokens, 7),
            vec![
                RunSpan {
                    start: 0,
                    end: 5,
                    color: Some(0xFFFF_0000),
                    font_style: FontStyle::BOLD,
                },
                RunSpan {
                    start: 5,
                    end: 6,
                    color: Some(0xFFFF_0000),
                    font_style: FontStyle::NONE,
                },
                RunSpan {
                    start: 6,
                    end: 7,
                    color: Some(0xFF00_0000),
                    font_style: FontStyle::NONE,
                },
            ]
        );
    }

    /// The newline the highlighter leaves out is a plain segment, and it joins a plain
    /// neighbour: two plain tokens on either side of it become one run.
    #[test]
    fn plain_runs_join_across_line_separators() {
        let tokens = [
            token(0, 1, None, FontStyle::NONE),
            token(2, 1, None, FontStyle::NONE),
        ];
        assert_eq!(
            plan_runs(&tokens, 3),
            vec![RunSpan {
                start: 0,
                end: 3,
                color: None,
                font_style: FontStyle::NONE,
            }]
        );
    }

    /// A coloured token ends the plain run: the uncovered newline stays plain and joins
    /// the token after it, not the styled one before it.
    #[test]
    fn a_styled_run_is_not_extended_across_an_uncovered_separator() {
        let tokens = [
            token(0, 1, Some(0xFFFF_0000), FontStyle::BOLD),
            token(2, 1, None, FontStyle::NONE),
        ];
        assert_eq!(
            plan_runs(&tokens, 3),
            vec![
                RunSpan {
                    start: 0,
                    end: 1,
                    color: Some(0xFFFF_0000),
                    font_style: FontStyle::BOLD,
                },
                RunSpan {
                    start: 1,
                    end: 3,
                    color: None,
                    font_style: FontStyle::NONE,
                },
            ]
        );
    }

    /// A token past the end is cut at the source's length: the plan never asks for a
    /// slice the source cannot provide (the highlighter should not produce one, but the
    /// renderer is total).
    #[test]
    fn ranges_are_clamped_to_the_source() {
        let tokens = [token(0, 10, Some(0xFF00_0000), FontStyle::NONE)];
        assert_eq!(
            plan_runs(&tokens, 4),
            vec![RunSpan {
                start: 0,
                end: 4,
                color: Some(0xFF00_0000),
                font_style: FontStyle::NONE,
            }]
        );
    }

    #[test]
    fn empty_sources_plan_no_runs() {
        assert!(plan_runs(&[], 0).is_empty());
    }
}
