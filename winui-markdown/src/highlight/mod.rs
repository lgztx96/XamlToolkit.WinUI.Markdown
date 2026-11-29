//! Syntax highlighting for code blocks through giallo: its builtin TextMate grammars and
//! GitHub Light / Dark Plus themes, plus the control's own MIDL3 and XAML grammars
//! registered from memory. Tokens are byte offsets into the source, a packed
//! ARGB colour and the theme's font attributes; unknown languages render as plain text.

mod giallo;

/// A token's font attributes, as bit flags.
///
/// A type of its own rather than giallo's (or tree-sitter's) type: the token model is
/// what the renderer consumes, and it should not change when the highlighter does. The
/// four attributes are exactly the ones XAML's `TextElement` can express - `FontWeight`
/// (bold), `FontStyle` (italic) and `TextDecorations` (underline, strikethrough).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct FontStyle(u8);

impl FontStyle {
    /// No attribute: the block's own font.
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const BOLD: Self = Self(0b0001);
    pub(crate) const ITALIC: Self = Self(0b0010);
    pub(crate) const UNDERLINE: Self = Self(0b0100);
    pub(crate) const STRIKETHROUGH: Self = Self(0b1000);

    /// Whether no font attribute is set.
    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether every attribute in `other` is also in `self`.
    pub(crate) const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The union of two attribute sets (a backend reports them one flag at a time).
    pub(crate) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// One contiguous, styled piece of source: `start`/`length` are byte offsets.
///
/// The fields are `u32` because a code block is text in a control, not a file: 4 GiB is
/// far past any source that can be shown, and two `u32` offsets plus the colour keep the
/// token at 20 bytes instead of the 24 a pair of `usize` would need on 64-bit targets.
/// The backend checks the source length before narrowing, so no offset is ever truncated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HighlightedToken {
    /// Byte offset into the code block's source.
    pub start: u32,
    /// Length in bytes.
    pub length: u32,
    /// `0xAARRGGBB`, alpha included - a theme colour can be translucent. Every piece the
    /// theme tokenizes carries its resolved foreground, including text no rule matched
    /// (the theme's default foreground); `None` only means the colour could not be
    /// converted, and such a piece inherits the control's code-block foreground.
    pub color: Option<u32>,
    /// The theme's bold/italic/underline/strikethrough for this piece.
    pub font_style: FontStyle,
}

/// Highlights `source` (UTF-8) as `language`, or `None` when no grammar can (the code block
/// then renders as plain text). `language` is the fence's language tag, matched lower-case.
///
/// A missing or unknown tag falls back to `betlang`, which detects the language from the
/// source. The guessed grammar then flows through the same highlighter.
pub(crate) fn highlight(
    language: &str,
    source: &str,
    is_dark: bool,
) -> Option<Vec<HighlightedToken>> {
    let language = language.to_lowercase();
    giallo::highlight(&language, source, is_dark)
        .or_else(|| giallo::highlight_detected(source, is_dark))
}

/// Appends a token, merging it into the previous one when they touch and share a colour
/// *and* font style - fewer, larger tokens (and so runs) for the same highlight. The
/// style is part of the merge key: folding a bold piece into a plain one of the same
/// colour would silently lose the bold.
fn push_token(
    tokens: &mut Vec<HighlightedToken>,
    start: u32,
    length: u32,
    color: Option<u32>,
    font_style: FontStyle,
) {
    if length == 0 {
        return;
    }
    if let Some(last) = tokens.last_mut()
        && last.start + last.length == start
        && last.color == color
        && last.font_style == font_style
    {
        last.length += length;
        return;
    }
    tokens.push(HighlightedToken {
        start,
        length,
        color,
        font_style,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The single public entry point delegates to the giallo backend: a known tag colours,
    /// an unknown one renders as plain text.
    #[test]
    fn highlight_delegates_to_giallo() {
        let tokens = highlight("rust", "fn main() { let x = 1; }", true).expect("rust tokens");
        assert!(tokens.iter().any(|token| token.color.is_some()));
        assert!(highlight("brainfuck", "x", true).is_none());
    }

    /// A block without a language tag - or with one the registry does not know - is
    /// detected from its contents, then highlighted with the detected grammar.
    #[test]
    fn an_unlabelled_block_detects_and_highlights() {
        for language in ["", "not-a-language"] {
            let tokens = highlight(language, "fn main() {\n    println!(\"hi\");\n}\n", true)
                .expect("the Rust block should be detected");
            assert!(tokens.iter().any(|token| token.color.is_some()));
            assert!(!tokens.is_empty());
        }
        // The detector is not confident about prose, so it stays plain instead of being
        // coloured with an arbitrary guessed grammar.
        assert!(highlight("", "hello world this is just prose without any code", true).is_none());
    }

    /// Contiguous pieces with the same colour and style are one token; a colour change, a
    /// style change or a gap starts a new one.
    #[test]
    fn tokens_merge_only_on_equal_colour_and_style() {
        let red = Some(0xFFFF_0000);
        let mut tokens = Vec::new();
        push_token(&mut tokens, 0, 2, red, FontStyle::BOLD);
        push_token(&mut tokens, 2, 3, red, FontStyle::BOLD);
        assert_eq!(tokens.len(), 1, "same colour and style must merge");
        assert_eq!(tokens[0].length, 5);

        // Same colour, different style: the bold must not be folded into the plain run.
        push_token(&mut tokens, 5, 1, red, FontStyle::NONE);
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[1].font_style, FontStyle::NONE);

        // Same style, different colour.
        push_token(&mut tokens, 6, 1, Some(0xFF00_0000), FontStyle::NONE);
        assert_eq!(tokens.len(), 3);

        // A gap (the highlighter leaves line separators out) also starts a new token.
        push_token(&mut tokens, 8, 1, Some(0xFF00_0000), FontStyle::NONE);
        assert_eq!(tokens.len(), 4);
    }

    /// An empty piece is not a token: it would only add an empty run.
    #[test]
    fn empty_tokens_are_dropped() {
        let mut tokens = Vec::new();
        push_token(&mut tokens, 4, 0, Some(0xFFFF_FFFF), FontStyle::NONE);
        assert!(tokens.is_empty());
    }

    /// The token is deliberately compact: two `u32` offsets instead of two `usize`s.
    #[test]
    fn token_stays_within_twenty_bytes() {
        assert!(std::mem::size_of::<HighlightedToken>() <= 20);
    }
}
