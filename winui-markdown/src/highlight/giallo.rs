//! giallo highlighting: TextMate grammars and themes. The registry is built once per
//! process from a subset dump compiled into the DLL (`highlight-subset.zst`: the 36 most
//! common grammars and four themes, generated from vendored tm-grammars/tm-themes JSON by
//! `tools/highlight-subset`), plus the control's own MIDL3 and XAML grammars and the
//! bundled VS Code 2026 themes, all registered from memory. A language outside the subset
//! renders as plain text, like any unknown language. A token carries the theme's colour
//! and whatever `fontStyle` it reports (the bundled themes style markup, not code).
//!
//! `Registry::load` also replaces giallo's process-wide scope repository, and that
//! repository is a `OnceLock`: whichever registry loads first wins; later loads are silently
//! ignored. That is safe when this component is the only giallo user in the process; a host
//! that loads a *different* giallo dump first would make the shared scope ids mean something
//! else and could quietly see wrong colours. Loading the same set (or not using giallo) is
//! fine.

use std::collections::HashMap;
use std::sync::OnceLock;

use giallo::{HighlightOptions, Registry, ThemeVariant};

use super::{FontStyle, HighlightedToken};

/// The control's default code themes are giallo's builtin GitHub Light and Dark Plus
/// pair, so fenced code matches the familiar VS Code GitHub palettes. The embedded VS
/// Code 2026 themes remain registered as a fallback for builds where those are missing.
const THEME_2026_LIGHT: &[u8] = include_bytes!("../../highlight-themes/2026-light.json");
const THEME_2026_DARK: &[u8] = include_bytes!("../../highlight-themes/2026-dark.json");

/// Generated subset dump (36 grammars + 4 themes); see `highlight-subset/README.md`.
const SUBSET: &[u8] = include_bytes!("../../highlight-subset.zst");

/// Picks GitHub Light / Dark Plus for a mode, falling back to the embedded VS Code 2026
/// themes only when the builtin pair is unavailable.
fn theme_name(registry: &Registry, is_dark: bool) -> &'static str {
    let preferred = if is_dark { "dark-plus" } else { "github-light" };
    if registry.contains_theme(preferred) {
        return preferred;
    }
    if is_dark { "2026 dark" } else { "2026 light" }
}

/// The control's MIDL3 grammar, compiled into the DLL: giallo's builtin set has no MIDL, and
/// the deployed component has no asset directory to load one from. It is registered with the
/// `midl` and `idl` aliases below.
const MIDL3_GRAMMAR: &[u8] = include_bytes!("../../grammars/midl3.tmLanguage.json");

/// The dedicated XAML grammar: it understands XAML-specific constructs (markup extensions,
/// attached properties), which the generic XML grammar does not.
const XAML_GRAMMAR: &[u8] = include_bytes!("../../grammars/xaml.tmLanguage.json");

/// The registry, built on first use and shared by every code block in the process.
/// `Registry` is `Send + Sync`; one build also avoids the dump decompression per thread.
static REGISTRY: OnceLock<Option<Registry>> = OnceLock::new();

/// Highlights `source` as `language` (a fence tag, already lower-case), or `None` when
/// giallo cannot: an unknown language, a theme missing from the registry, or a grammar the
/// tokenizer rejects (only a broken grammar regex can do that - the builtin grammars are
/// validated upstream, MIDL3 and XAML by the tests here). `None` means plain text.
///
/// The tag is handed to giallo as written: the registry knows every grammar name and alias,
/// including the spellings `bash`, `shell`, `c++` and `c#`.
pub(super) fn highlight(
    language: &str,
    source: &str,
    is_dark: bool,
) -> Option<Vec<HighlightedToken>> {
    let registry = REGISTRY.get_or_init(create_registry).as_ref()?;
    highlight_with(registry, language, source, is_dark)
}

/// Builds the registry on first use from the compiled-in subset dump plus MIDL3, XAML
/// and the 2026 themes. `Registry::load` restores the process-wide scope repository.
fn create_registry() -> Option<Registry> {
    let mut registry = match Registry::load(SUBSET) {
        Ok(registry) => registry,
        Err(error) => {
            eprintln!("markdown: giallo subset registry unavailable: {error}");
            return None;
        }
    };
    // `load` comes back already linked; a grammar under a new name may still be added,
    // but only a second `link_grammars` resolves the external includes of the additions.
    for (name, bytes) in [("MIDL3", MIDL3_GRAMMAR), ("XAML", XAML_GRAMMAR)] {
        if let Err(error) = registry.add_grammar_from_bytes(bytes) {
            eprintln!("markdown: giallo cannot register {name}: {error}");
            return None;
        }
    }
    registry.add_alias("midl3", "midl");
    registry.add_alias("midl3", "idl");
    registry.link_grammars();
    for (name, bytes) in [
        ("2026 Light", THEME_2026_LIGHT),
        ("2026 Dark", THEME_2026_DARK),
    ] {
        if let Err(error) = registry.add_theme_from_bytes(bytes) {
            eprintln!("markdown: giallo cannot register theme {name}: {error}");
        }
    }
    Some(registry)
}

/// Runs the registry highlighter and folds its per-line tokens into one flat, contiguous
/// `Vec` over the source.
fn highlight_with(
    registry: &Registry,
    grammar: &str,
    source: &str,
    is_dark: bool,
) -> Option<Vec<HighlightedToken>> {
    let theme_name = theme_name(registry, is_dark);
    if !registry.contains_theme(theme_name) {
        eprintln!("markdown: giallo theme `{theme_name}` is not in the registry");
        return None;
    }
    let options = HighlightOptions::new(grammar, ThemeVariant::Single(theme_name));
    let highlighted = match registry.highlight(source, &options) {
        Ok(highlighted) => highlighted,
        Err(error) => {
            eprintln!("markdown: giallo cannot highlight `{grammar}`: {error}");
            return None;
        }
    };
    let ThemeVariant::Single(_) = highlighted.theme else {
        return None; // Unreachable: the options ask for a single theme above.
    };

    // The token model stores byte offsets as `u32`; refusing an unrepresentable source
    // here keeps every cast below lossless (and 4 GiB of code in one control is not a
    // case worth defining).
    let source_len = u32::try_from(source.len()).ok()?;

    debug_assert!(
        !source.contains('\r'),
        "md4c normalizes code-block line endings to LF"
    );

    let mut tokens = Vec::new();
    // giallo's `Color` exposes its channels only through a formatted hex string, so every
    // conversion allocates. A block reuses a handful of theme colours, so convert each
    // one once per source instead of once per token.
    let mut colors: HashMap<giallo::Color, Option<u32>> = HashMap::new();
    let mut start = 0u32;
    for (index, line) in highlighted.tokens.iter().enumerate() {
        for token in line {
            let length = token.text.len() as u32;
            let (color, font_style) = match &token.style {
                ThemeVariant::Single(style) => (
                    // Every token carries the theme's resolved foreground; text no rule
                    // matched keeps the theme's default foreground.
                    *colors
                        .entry(style.foreground)
                        .or_insert_with(|| argb(style.foreground)),
                    font_style(style.font_style),
                ),
                ThemeVariant::Dual { .. } => (None, FontStyle::NONE), // unreachable
            };
            super::push_token(&mut tokens, start, length, color, font_style);
            start += length;
        }
        // giallo tokenizes line by line and its offsets are per line: the `\n` each line
        // ends with is in no token, so the running offset crosses it here.
        if index + 1 < highlighted.tokens.len() {
            start += 1;
        }
    }
    // The tokens are contiguous slices of each line, so they must cover the source exactly
    // once. If they do not (a grammar or giallo change), every offset past the hole is
    // wrong and plain text beats scrambled colours - the same answer as no highlighter.
    if start != source_len {
        eprintln!("markdown: giallo tokens for `{grammar}` cover {start} of {source_len} bytes");
        return None;
    }
    Some(tokens)
}

/// The theme colour as `0xAARRGGBB`, giallo's alpha included.
///
/// `giallo::Color` keeps its channels private; its public view is `as_hex`, which is
/// `#RRGGBB` for an opaque colour and `#RRGGBBAA` when the theme set alpha. Parsing it
/// once here is the only colour conversion the token model sees - no `giallo` type
/// escapes this module, and the token carries the packed value the brush cache keys on.
fn argb(color: giallo::Color) -> Option<u32> {
    let hex = color.as_hex();
    let digits = hex.strip_prefix('#')?;
    let packed = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(0xFF00_0000 | packed),
        // `#RRGGBBAA` parses as `0xRRGGBBAA`; the token's `0xAARRGGBB` is a byte rotate.
        8 => Some(packed.rotate_right(8)),
        _ => None,
    }
}

/// giallo's font attributes as the token model's own flags - one conversion, so the token
/// type never depends on a highlighter's type.
fn font_style(style: giallo::FontStyle) -> FontStyle {
    let mut mapped = FontStyle::NONE;
    if style.contains(giallo::FontStyle::BOLD) {
        mapped = mapped.union(FontStyle::BOLD);
    }
    if style.contains(giallo::FontStyle::ITALIC) {
        mapped = mapped.union(FontStyle::ITALIC);
    }
    if style.contains(giallo::FontStyle::UNDERLINE) {
        mapped = mapped.union(FontStyle::UNDERLINE);
    }
    if style.contains(giallo::FontStyle::STRIKETHROUGH) {
        mapped = mapped.union(FontStyle::STRIKETHROUGH);
    }
    mapped
}

/// Highlights a code block whose fence had no usable language by detecting the language
/// from the source with `betlang`, a small language-detection model.
pub(super) fn highlight_detected(source: &str, is_dark: bool) -> Option<Vec<HighlightedToken>> {
    let detection = betlang::detect(source);
    let (confidence, language) = detection.top_languages().next()?;
    // The model is calibrated: ambiguous snippets report split probabilities. Highlighting
    // with a coin-flip guess is worse than leaving the block plain, so require a clear win.
    if confidence < 0.5 {
        return None;
    }
    let grammar = detected_grammar(language);
    let registry = REGISTRY.get_or_init(create_registry).as_ref()?;
    if !registry.contains_grammar(grammar) {
        return None;
    }
    highlight_with(registry, grammar, source, is_dark)
}

/// Maps a detector label to the grammar name (or alias) giallo knows. Most labels already
/// are grammar names or aliases (`cs` → `csharp`, `shell` → `shellscript`); these are the
/// ones that are not.
fn detected_grammar(language: betlang::Language) -> &'static str {
    match language {
        betlang::Language::ObjectiveC => "objc",
        betlang::Language::Gemfile | betlang::Language::Gemspec => "ruby",
        betlang::Language::Gradle => "groovy",
        betlang::Language::Vba => "vb",
        other => other.slug(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// giallo prints `#RRGGBB`, or `#RRGGBBAA` when the theme colour is translucent; the
    /// token keeps that alpha and stores the channels as `0xAARRGGBB`.
    #[test]
    fn argb_keeps_alpha_and_channel_order() {
        assert_eq!(
            argb(giallo::Color::from_hex("#112233").expect("colour")),
            Some(0xFF11_2233)
        );
        assert_eq!(
            argb(giallo::Color::from_hex("#11223344").expect("colour")),
            Some(0x4411_2233)
        );
        assert_eq!(
            argb(giallo::Color::from_hex("#00000000").expect("colour")),
            Some(0x0000_0000)
        );
    }

    /// Every attribute giallo reports reaches the token model's flags.
    #[test]
    fn font_style_flags_are_mapped() {
        let mapped = font_style(giallo::FontStyle::from_theme_str(
            "bold italic underline strikethrough",
        ));
        for flag in [
            FontStyle::BOLD,
            FontStyle::ITALIC,
            FontStyle::UNDERLINE,
            FontStyle::STRIKETHROUGH,
        ] {
            assert!(mapped.contains(flag), "missing {flag:?} in {mapped:?}");
        }
        assert!(font_style(giallo::FontStyle::default()).is_empty());
    }

    /// The style is not only mapped in isolation: a theme rule that asks for bold/italic
    /// must produce tokens carrying it (markdown markup is both themes' own styled scope).
    #[test]
    fn theme_font_styles_reach_tokens() {
        let tokens = highlight("markdown", "**bold** *italic*", true).expect("markdown tokens");
        assert!(
            tokens
                .iter()
                .any(|token| token.font_style.contains(FontStyle::BOLD)),
            "no bold token: {tokens:?}"
        );
        assert!(
            tokens
                .iter()
                .any(|token| token.font_style.contains(FontStyle::ITALIC)),
            "no italic token: {tokens:?}"
        );
    }

    #[test]
    fn themes_exist_in_the_registry() {
        let registry = create_registry().expect("builtin registry");
        assert_eq!(theme_name(&registry, true), "dark-plus");
        assert_eq!(theme_name(&registry, false), "github-light");
        assert!(
            registry.contains_theme("github-light"),
            "GitHub Light missing"
        );
        assert!(registry.contains_theme("dark-plus"), "Dark Plus missing");
        // The bundled VS Code 2026 themes stay available as a fallback.
        assert!(registry.contains_theme("2026 light"), "2026 Light missing");
        assert!(registry.contains_theme("2026 dark"), "2026 Dark missing");
        assert!(
            !registry.contains_theme("vs-dark"),
            "vs-dark unexpectedly bundled"
        );
    }

    #[test]
    fn every_fence_tag_resolves_in_the_registry() {
        let registry = create_registry().expect("builtin registry");
        // Tags are handed to giallo as written; these are the spellings the control
        // documents as supported, most of them registry aliases.
        for tag in [
            "c", "cpp", "csharp", "json", "rust", "xml", "xaml", "python", "go", "yaml", "js",
            "ts", "py", "yml", "bash", "shell", "c++", "c#", "midl", "idl", "midl3",
        ] {
            assert!(registry.contains_grammar(tag), "`{tag}` missing");
        }
        // A language the registry does not know still renders as plain text.
        assert!(!registry.contains_grammar("not-a-language"));
    }

    /// The shared registry lives in a `OnceLock`, which requires this; it also documents
    /// that the highlighter can be reached from any thread (the UI thread is still the only
    /// caller).
    #[test]
    fn registry_is_shareable_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Registry>();
    }

    /// The contract the element relies on: tokens arrive in order, never overlap, colour at
    /// least one of them, and leave at most the line separators uncovered (giallo tokenizes
    /// line by line, so the `\n` - and a `\r` in front of it - is in no token).
    fn assert_covers(language: &str, source: &str, is_dark: bool) -> Vec<HighlightedToken> {
        let tokens = highlight(language, source, is_dark)
            .unwrap_or_else(|| panic!("`{language}` has no giallo highlighter"));
        assert!(!tokens.is_empty(), "`{language}` produced no tokens");
        assert!(
            tokens.iter().any(|token| token.color.is_some()),
            "`{language}` has no coloured token: {tokens:?}"
        );
        let line_separator = |text: &str| text.bytes().all(|byte| byte == b'\n' || byte == b'\r');
        let mut position = 0;
        for token in &tokens {
            let start = token.start as usize;
            let end = start + token.length as usize;
            assert!(start >= position, "`{language}` tokens overlap: {tokens:?}");
            assert!(
                line_separator(&source[position..start]),
                "`{language}` leaves `{:?}` uncovered",
                &source[position..start]
            );
            assert!(source.is_char_boundary(start));
            position = end;
            assert!(source.is_char_boundary(position));
        }
        assert!(
            line_separator(&source[position..]),
            "`{language}` leaves `{:?}` uncovered",
            &source[position..]
        );
        tokens
    }

    #[test]
    fn rust_highlights_in_both_themes() {
        let dark = assert_covers("rust", "fn main() { let x = 1; }", true);
        let light = assert_covers("rust", "fn main() { let x = 1; }", false);
        // Dark Plus and GitHub Light are different: at least one colour must differ,
        // otherwise `is_dark` would be ignored.
        assert_ne!(
            dark.iter().map(|token| token.color).collect::<Vec<_>>(),
            light.iter().map(|token| token.color).collect::<Vec<_>>()
        );
        // `fn` resolves to the themes' storage/keyword colour, not the fallback foreground.
        assert!(
            dark.iter().any(|token| token.color == Some(0xFF56_9CD6)),
            "Dark Plus keyword colour missing: {dark:?}"
        );
        assert!(
            light.iter().any(|token| token.color == Some(0xFFD7_3A49)),
            "GitHub Light keyword colour missing: {light:?}"
        );
    }

    #[test]
    fn midl_grammar_highlights() {
        let tokens = assert_covers("midl3", "runtimeclass C { void M(); }", true);
        assert!(
            tokens.len() > 1,
            "one token means the grammar did not split the source"
        );

        let source = "runtimeclass C { public String Name { get; set; } }";
        let tokens = assert_covers("midl3", source, true);
        let color_at = |needle: &str| {
            let position = source.find(needle).unwrap();
            tokens
                .iter()
                .find(|token| {
                    let start = token.start as usize;
                    start <= position && position < start + token.length as usize
                })
                .unwrap_or_else(|| panic!("no token covers {needle}"))
                .color
        };
        assert_eq!(
            color_at("get"),
            color_at("public"),
            "get should use the keyword colour"
        );
        assert_eq!(
            color_at("set"),
            color_at("public"),
            "set should use the keyword colour"
        );
    }

    /// The dedicated XAML grammar is registered from memory; it understands XAML-specific
    /// constructs (markup extensions), which the generic XML grammar did not.
    #[test]
    fn xaml_grammar_highlights() {
        let tokens = assert_covers("xaml", "<Button Content=\"{Binding Name}\" />", true);
        assert!(
            tokens.len() > 2,
            "xaml did not split the source: {tokens:?}"
        );
    }

    #[test]
    fn unknown_languages_are_ignored() {
        assert!(highlight("brainfuck", "x", true).is_none());
        assert!(highlight("", "x", true).is_none());
    }

    /// Detection aliases and the extra themes are present; other languages stay plain.
    #[test]
    fn subset_carries_detection_aliases_and_themes() {
        let registry = create_registry().expect("subset registry");
        for grammar in [
            "plain", "text", "cs", "shell", "dockerfile", "batch", "objectivec", "gradle",
            "md", "rs", "rb", "sh", "zsh", "ps1", "makefile", "htm",
        ] {
            assert!(registry.contains_grammar(grammar), "`{grammar}` missing");
        }
        for theme in ["github-light", "dark-plus", "github-dark", "light-plus"] {
            assert!(registry.contains_theme(theme), "theme `{theme}` missing");
        }
        assert!(highlight("haskell", "main = putStrLn \"hi\"", true).is_none());
    }
}
