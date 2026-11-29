//! Parser-level tests: the callback stream md4c reports, classified the way the driver
//! classifies it, through the same [`Sink`] trait the renderer's driver implements. The
//! element construction itself needs a UI thread and is covered by the end-to-end sample
//! host.

use crate::markdown_parse::md4c::{
    self, Block, BlockKind, Sink, Span, SpanKind, TextAlign, TextKind,
};
use crate::markdown_parse::strip_metadata;

/// Records what the parser reports: one line per block/span boundary and per buffered
/// text run, so the tests assert on the event stream rather than on XAML.
struct Trace {
    lines: Vec<String>,
    depth: usize,
    /// The run being collected; consecutive text (or code) events become one line.
    pending: String,
    pending_kind: Option<TextKind>,
}

impl Trace {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            depth: 0,
            pending: String::new(),
            pending_kind: None,
        }
    }

    fn push(&mut self, line: impl std::fmt::Display) {
        let indent = "  ".repeat(self.depth);
        self.lines.push(format!("{indent}{line}"));
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.pending);
        match self.pending_kind {
            Some(TextKind::Code) => self.push(format_args!("code {text:?}")),
            _ => self.push(format_args!("text {text:?}")),
        }
        self.pending_kind = None;
    }

    fn text_run(&mut self, kind: TextKind, text: &str) {
        if self.pending_kind != Some(kind) {
            self.flush();
            self.pending_kind = Some(kind);
        }
        self.pending.push_str(text);
    }
}

fn align_name(align: Option<TextAlign>) -> &'static str {
    match align {
        Some(TextAlign::Left) => "left",
        Some(TextAlign::Center) => "center",
        Some(TextAlign::Right) => "right",
        None => "default",
    }
}

fn describe_block(block: &Block) -> String {
    match block {
        Block::Doc => "Doc".to_string(),
        Block::Quote => "Quote".to_string(),
        Block::Admonition { .. } => "Admonition".to_string(),
        Block::Ul => "Ul".to_string(),
        Block::Ol { start } => format!("Ol start={start}"),
        Block::Li { task: Some(true) } => "Item task=checked".to_string(),
        Block::Li { task: Some(false) } => "Item task=unchecked".to_string(),
        Block::Li { task: None } => "Item".to_string(),
        Block::Hr => "rule".to_string(),
        Block::Heading { level } => format!("heading level={level}"),
        #[cfg(feature = "mermaid")]
        Block::Code { language } if crate::mermaid::is_fence_language(language) => {
            format!("mermaid fence lang={language:?}")
        }
        Block::Code { language } => format!("code block lang={language:?}"),
        Block::Html => "Html".to_string(),
        Block::Paragraph => "Paragraph".to_string(),
        Block::Table { columns, rows } => format!("table cols={columns} rows={rows}"),
        Block::Thead => "TableHead".to_string(),
        Block::Tbody => "TableBody".to_string(),
        Block::Tr => "TableRow".to_string(),
        Block::Th { align } => format!("TableCell th align={}", align_name(*align)),
        Block::Td { align } => format!("TableCell td align={}", align_name(*align)),
        Block::FootnoteDefs => "FootnoteDefs".to_string(),
        Block::FootnoteDef { id } => format!("footnote definition id={id}"),
        Block::Blank => "Blank".to_string(),
    }
}

fn describe_span(span: &Span) -> String {
    match span {
        Span::Em => "Emphasis".to_string(),
        Span::Strong => "Strong".to_string(),
        Span::Del => "Strikethrough".to_string(),
        Span::Link { href, autolink } => {
            if *autolink {
                format!("link Autolink dest={href:?}")
            } else {
                format!("link Inline dest={href:?}")
            }
        }
        Span::Image { src, .. } => format!("image src={src:?}"),
        Span::Code => "Code".to_string(),
        Span::Math => "Math".to_string(),
        Span::MathDisplay => "DisplayMath".to_string(),
        Span::Wikilink { target } => format!("link Wikilink dest={target:?}"),
        Span::Superscript => "Superscript".to_string(),
        Span::Subscript => "Subscript".to_string(),
        Span::FootnoteRef { id } => format!("footnote ref {id}"),
        Span::Mark => "Mark".to_string(),
        Span::Plain => "Plain".to_string(),
    }
}

impl Sink for Trace {
    fn enter_block(&mut self, block: Block) {
        self.flush();
        self.push(format_args!("enter {}", describe_block(&block)));
        self.depth += 1;
    }

    fn leave_block(&mut self, kind: BlockKind) {
        self.flush();
        self.depth = self.depth.saturating_sub(1);
        self.push(format_args!("leave {kind:?}"));
    }

    fn enter_span(&mut self, span: Span) {
        self.flush();
        self.push(format_args!("enter {}", describe_span(&span)));
        self.depth += 1;
    }

    fn leave_span(&mut self, kind: SpanKind) {
        self.flush();
        self.depth = self.depth.saturating_sub(1);
        self.push(format_args!("leave {kind:?}"));
    }

    fn text(&mut self, kind: TextKind, text: &str) {
        match kind {
            TextKind::Text | TextKind::Code => self.text_run(kind, text),
            TextKind::Br => {
                self.flush();
                self.push("hard break");
            }
            TextKind::SoftBr => {
                self.flush();
                self.push("soft break");
            }
            TextKind::Html => {
                self.flush();
                self.push(format_args!("html {text:?}"));
            }
            TextKind::Math => {
                self.flush();
                self.push(format_args!("math {text:?}"));
            }
        }
    }
}

/// The parser-level trace of `markdown`.
fn trace(markdown: &str) -> Vec<String> {
    let mut trace = Trace::new();
    md4c::parse(strip_metadata(markdown), &mut trace);
    trace.lines
}

fn joined(lines: &[String]) -> String {
    lines.join("\n")
}

#[test]
fn parses_headings_and_inline_spans() {
    let lines = trace("# Title\n\nSome **bold** and *italic* and `code`.\n");
    let all = joined(&lines);
    assert!(all.contains("enter heading level=1"), "{all}");
    assert!(all.contains("enter Strong"), "{all}");
    assert!(all.contains("enter Emphasis"), "{all}");
    assert!(all.contains("code \"code\""), "{all}");
}

#[test]
fn parses_cr_only_line_endings() {
    // A WinUI `TextBox` supplies `\r` between lines; md4c treats it as a line ending, so
    // the text is parsed as-is (no normalisation pass).
    let all = joined(&trace("# Title\r\rSome **bold** and a [link](page.md)."));
    assert!(all.contains("enter heading level=1"), "{all}");
    assert!(all.contains("enter Strong"), "{all}");
    assert!(all.contains("enter link Inline dest=\"page.md\""), "{all}");
}

#[test]
fn parses_tables_with_alignment() {
    let lines = trace("| a | b | c |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n");
    let all = joined(&lines);
    assert!(all.contains("enter table cols=3 rows=3"), "{all}");
    assert!(all.contains("enter TableHead"), "{all}");
    assert!(all.contains("enter TableRow"), "{all}");
    assert_eq!(all.matches("enter TableCell").count(), 9, "{all}");
    // The alignment arrives per cell (`Th`/`Td` detail), not as a table-level row.
    assert!(all.contains("TableCell th align=left"), "{all}");
    assert!(all.contains("TableCell th align=center"), "{all}");
    assert!(all.contains("TableCell th align=right"), "{all}");
    assert!(all.contains("TableCell td align=left"), "{all}");
}

/// A row that names fewer columns than the alignment row still matches the table's shape.
#[test]
fn parses_tables_with_missing_cells() {
    let lines = trace("| a | b | c |\n|---|---|---|\n| 1 |\n");
    let all = joined(&lines);
    assert!(all.contains("enter table cols=3 rows=2"), "{all}");
    assert_eq!(all.matches("enter TableCell").count(), 6, "{all}");
}

/// A `---` inside the body is a thematic break, like it always was.
#[test]
fn thematic_break_is_not_a_metadata_block() {
    let lines = trace("# h\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n```json\n{}\n```\n");
    let all = joined(&lines);
    assert!(all.contains("rule"), "{all}");
    assert!(all.contains("code block lang=\"json\""), "{all}");
}

/// A `---` at the document head with proper delimiters *is* a metadata block; its
/// content never reaches the parser.
#[test]
fn metadata_blocks_are_recognized_and_ignored() {
    let lines = trace("---\ntitle: hello\n---\n\n# body\n");
    let all = joined(&lines);
    assert!(!all.contains("title"), "{all}");
    assert!(!all.contains("rule"), "{all}");
    assert!(all.contains("enter heading level=1"), "{all}");

    // The `+++` form is cut as well.
    let all = joined(&trace("+++\ntitle: hello\n+++\n\n# body\n"));
    assert!(!all.contains("title"), "{all}");
    assert!(all.contains("enter heading level=1"), "{all}");
}

#[test]
fn parses_task_lists() {
    let lines = trace("- [x] done\n- [ ] todo\n");
    let all = joined(&lines);
    assert!(all.contains("Item task=checked"), "{all}");
    assert!(all.contains("Item task=unchecked"), "{all}");
    assert!(all.contains("text \"done\""), "{all}");
    assert!(all.contains("text \"todo\""), "{all}");
}

#[test]
fn parses_links_and_autolinks() {
    let lines = trace(
        "[text](page.md \"t\") and <https://example.com/auto> and <a@b.c> and [r][id]\n\n[id]: https://example.com/ref\n",
    );
    let all = joined(&lines);
    assert!(all.contains("enter link Inline dest=\"page.md\""), "{all}");
    assert!(
        all.contains("enter link Autolink dest=\"https://example.com/auto\""),
        "{all}"
    );
    // md4c reports an e-mail autolink with its `mailto:` scheme.
    assert!(
        all.contains("enter link Autolink dest=\"mailto:a@b.c\""),
        "{all}"
    );
    // A reference link resolves to a plain `Hyperlink` as well.
    assert!(
        all.contains("enter link Inline dest=\"https://example.com/ref\""),
        "{all}"
    );
}

/// Bare URLs, `www.` hosts and e-mail addresses are autolinks: md4c parses them itself,
/// so the rescan pass the pulldown dialect needed is gone.
#[test]
fn parses_bare_urls_and_emails_as_autolinks() {
    let all = joined(&trace(
        "see https://example.com/x, www.example.com/a and mail john@example.org.\n",
    ));
    assert!(
        all.contains("enter link Autolink dest=\"https://example.com/x\""),
        "{all}"
    );
    assert!(
        all.contains("enter link Autolink dest=\"http://www.example.com/a\""),
        "{all}"
    );
    assert!(
        all.contains("enter link Autolink dest=\"mailto:john@example.org\""),
        "{all}"
    );
}

#[test]
fn image_alt_keeps_inline_code_and_nested_images_inside_the_image() {
    let all = joined(&trace("![use `code` here](a.png)\n\n![a ![b](x) c](y)\n"));

    let image = all.find("enter image src=\"a.png\"").unwrap();
    let code = all.find("code \"code\"").unwrap();
    let image_end = all[image..].find("leave Image").unwrap() + image;
    assert!(image < code && code < image_end, "{all}");

    let outer = all.find("enter image src=\"y\"").unwrap();
    let inner = all.find("enter image src=\"x\"").unwrap();
    let inner_end = all[inner..].find("leave Image").unwrap() + inner;
    let outer_end = all[inner_end + 1..].find("leave Image").unwrap() + inner_end + 1;
    assert!(
        outer < inner && inner < inner_end && inner_end < outer_end,
        "{all}"
    );
}

#[test]
fn parses_wikilinks() {
    let lines = trace("[[foo]] and [[bar|label]]\n");
    let all = joined(&lines);
    assert!(all.contains("enter link Wikilink dest=\"foo\""), "{all}");
    assert!(all.contains("enter link Wikilink dest=\"bar\""), "{all}");
}

#[test]
fn parses_code_blocks_with_language() {
    let lines = trace("```rust extra info\nfn main() {}\n```\n\n    indented\n");
    let all = joined(&lines);
    // md4c's `lang` attribute is the fence's first info word.
    assert!(all.contains("enter code block lang=\"rust\""), "{all}");
    assert!(all.contains("enter code block lang=\"\""), "{all}");
    // The block's source arrives as code text, buffered into one run.
    assert!(all.contains("code \"fn main() {}\\n\""), "{all}");
    assert!(all.contains("code \"indented\\n\""), "{all}");
}

/// The three Mermaid aliases select the diagram path; a language that merely starts
/// with `mermaid` (or any other fence) stays a code block.
#[cfg(feature = "mermaid")]
#[test]
fn parses_mermaid_fences_by_alias() {
    let lines = trace(
        "```mermaid\nflowchart LR\n    A --> B\n```\n\n```mmd\npie\n```\n\n```MermaidJs\nflowchart TD\n```\n\n```mermaid2\nnot a diagram\n```\n",
    );
    let all = joined(&lines);
    assert!(all.contains("mermaid fence lang=\"mermaid\""), "{all}");
    assert!(all.contains("mermaid fence lang=\"mmd\""), "{all}");
    assert!(all.contains("mermaid fence lang=\"MermaidJs\""), "{all}");
    assert!(all.contains("code block lang=\"mermaid2\""), "{all}");
    assert!(
        all.contains("code \"flowchart LR\\n    A --> B\\n\""),
        "{all}"
    );
}

/// Without the `mermaid` feature, every Mermaid fence is just a fenced code block.
#[cfg(not(feature = "mermaid"))]
#[test]
fn mermaid_fences_are_code_blocks_without_feature() {
    let lines = trace("```mermaid\nflowchart LR\n    A --> B\n```\n\n```mmd\npie\n```\n");
    let all = joined(&lines);
    assert!(!all.contains("mermaid fence"), "{all}");
    assert!(all.contains("code block lang=\"mermaid\""), "{all}");
    assert!(all.contains("code block lang=\"mmd\""), "{all}");
    assert!(
        all.contains("code \"flowchart LR\\n    A --> B\\n\""),
        "{all}"
    );
}

#[test]
fn parses_emphasis_strong_strike() {
    let lines = trace("**b** *i* ~~s~~ **b *i* b**\n");
    let all = joined(&lines);
    assert!(all.contains("enter Strong"), "{all}");
    assert!(all.contains("enter Emphasis"), "{all}");
    assert!(all.contains("enter Strikethrough"), "{all}");
    // Nesting stays nested in the event stream; the element merges it.
    assert!(all.matches("enter Strong").count() == 2, "{all}");
}

#[test]
fn parses_subscript_and_superscript() {
    let lines = trace("a ~x~ b ^y^ c\n");
    let all = joined(&lines);
    assert!(all.contains("enter Subscript"), "{all}");
    assert!(all.contains("enter Superscript"), "{all}");
    assert!(all.contains("text \"x\""), "{all}");
    assert!(all.contains("text \"y\""), "{all}");
}

/// md4c's sub/superscripts are intraword (`H~2~O`, `E = mc^2^`), so no rescan applies.
#[test]
fn parses_intraword_subscript_and_superscript() {
    let all = joined(&trace("H~2~O and E = mc^2^ and a ~b~ c\n"));
    assert!(all.contains("enter Subscript"), "{all}");
    assert!(all.contains("enter Superscript"), "{all}");
    assert!(all.contains("text \"2\""), "{all}");
}

#[test]
fn parses_nested_lists() {
    let lines = trace("1. one\n   - a\n   - b\n2. two\n");
    let all = joined(&lines);
    assert!(all.contains("enter Ol start=1"), "{all}");
    assert!(all.contains("enter Ul"), "{all}");
    assert_eq!(all.matches("enter Item").count(), 4, "{all}");
}

#[test]
fn parses_loose_and_empty_list_items() {
    let lines = trace("- one\n\n- two\n");
    let all = joined(&lines);
    // Every loose item's content arrives wrapped in a paragraph; the driver flattens
    // the first one into the item.
    assert_eq!(all.matches("enter Paragraph").count(), 2, "{all}");
    assert_eq!(all.matches("enter Item").count(), 2, "{all}");
    // An empty item is one `Item` with no content.
    let all = joined(&trace("- \n- b\n"));
    assert_eq!(all.matches("enter Item").count(), 2, "{all}");
    assert!(all.contains("text \"b\""), "{all}");
}

#[test]
fn parses_block_quotes_including_gfm_kinds() {
    let lines = trace("> plain\n\n> [!NOTE]\n> note text\n");
    let all = joined(&lines);
    assert_eq!(all.matches("enter Quote").count(), 1, "{all}");
    // The GFM alert is md4c's admonition block; the control renders both as the quote.
    assert_eq!(all.matches("enter Admonition").count(), 1, "{all}");
    assert!(all.contains("text \"note text\""), "{all}");
}

#[test]
fn parses_footnotes() {
    let lines = trace("Text[^1] here[^2].\n\n[^1]: the note\n\n[^2]: other\n");
    let all = joined(&lines);
    assert!(all.contains("footnote ref 1"), "{all}");
    assert!(all.contains("footnote ref 2"), "{all}");
    assert!(all.contains("enter footnote definition id=1"), "{all}");
    assert!(all.contains("text \"the note\""), "{all}");
}

/// md4c has no definition lists: `term\n: definition` stays a paragraph with a soft
/// break (a documented dialect difference from the pulldown build).
#[test]
fn parses_math_spans() {
    let lines = trace("$inline$ and $$display$$\n\nterm\n: definition\n");
    let all = joined(&lines);
    assert!(all.contains("enter Math"), "{all}");
    assert!(all.contains("enter DisplayMath"), "{all}");
    assert!(all.contains("math \"inline\""), "{all}");
    assert!(all.contains("math \"display\""), "{all}");
    // The definition-list syntax is plain text now.
    assert!(all.contains("text \": definition\""), "{all}");
}

/// Raw HTML is reported as HTML text and never as document text; the driver drops it.
#[test]
fn html_is_reported_as_html_text() {
    let lines = trace("<div>\nraw\n</div>\n\ninline <b>bold</b>\n");
    let all = joined(&lines);
    assert!(all.contains("enter Html"), "{all}");
    assert!(all.contains("html \"<div>\""), "{all}");
    assert!(all.contains("html \"raw\""), "{all}");
    assert!(all.contains("html \"<b>\""), "{all}");
    assert!(!all.contains("text \"raw\""), "{all}");
    assert!(!all.contains("text \"<div>\""), "{all}");
    assert!(!all.contains("text \"<b>\""), "{all}");
    // The text between inline tags is ordinary text.
    assert!(all.contains("text \"bold\""), "{all}");
}

/// md4c has no heading attributes: `{#id .cls}` stays part of the heading's text (a
/// documented dialect difference from the pulldown build).
#[test]
fn heading_attributes_stay_in_the_text() {
    let all = joined(&trace("# Title {#id .cls}\n"));
    assert!(all.contains("enter heading level=1"), "{all}");
    assert!(all.contains("text \"Title {#id .cls}\""), "{all}");
}

/// The comment block the syntax doc contains: md4c reports its lines (and the newlines
/// between them) as HTML text, so a CRLF source cannot leak a stray text run - the
/// regression the pulldown build needed an event filter for.
#[test]
fn ignores_html_block_text_events_of_a_crlf_source() {
    let lf = "There is a Comment below this line.\n<!-- Comments are now Implemented -->\n\n&nbsp;\n\n# PARAGRAPHS\n";
    let crlf = "There is a Comment below this line.\r\n<!-- Comments are now Implemented -->\r\n\r\n&nbsp;\r\n\r\n# PARAGRAPHS\r\n";
    assert_eq!(trace(crlf), trace(lf));
    let all = joined(&trace(crlf));
    assert!(
        all.contains("html \"<!-- Comments are now Implemented -->\""),
        "{all}"
    );
    assert!(!all.contains("text \"<!--"), "{all}");
    // The entity decodes to a non-breaking space.
    assert!(all.contains("text \"\\u{a0}\""), "{all}");
    assert!(all.contains("enter heading level=1"), "{all}");

    let lf = "<div>\nraw\n</div>\n\n# Title\n";
    let crlf = "<div>\r\nraw\r\n</div>\r\n\r\n# Title\r\n";
    assert_eq!(trace(crlf), trace(lf));
    let all = joined(&trace(crlf));
    assert!(!all.contains("text \"raw\""), "{all}");
    assert!(all.contains("enter heading level=1"), "{all}");
}

#[test]
fn parses_hard_and_soft_breaks() {
    let lines = trace("a  \nb\nc\n");
    let all = joined(&lines);
    assert!(all.contains("hard break"), "{all}");
    assert!(all.contains("soft break"), "{all}");
}

/// The sample the C# host renders: every block the trace must find (and nothing the
/// metadata strip would swallow).
#[test]
fn parses_the_csharp_sample() {
    let sample = r#"# Heading one

A paragraph with **bold**, *italic*, ~~strike~~, `inline code`, a [link](page.md),
an autolink <https://example.com/auto>, H~2~O and E = mc^2^.

Code blocks, highlighted by giallo:

```rust
fn main() {
let values: Vec<u32> = (0..3).collect();
println!("{values:?}");
}
```

```csharp
public sealed class Demo
{
public int Value => 42;
}
```

## Heading two

- bullet one
- bullet two with `bordered code`

1. ordered one
2. ordered two

- [x] done
- [ ] todo

> A quote with *emphasis*.

| Feature | State |
|---------|-------|
| table   | ok    |
| borders | ok    |

---

```json
{ "component": "XamlToolkit.WinUI.Markdown", "rust": true }
```
"#;
    let lines = trace(sample);
    let all = joined(&lines);
    assert!(all.contains("enter heading level=1"), "{all}");
    assert!(all.contains("enter heading level=2"), "{all}");
    assert!(all.contains("enter Strong"), "{all}");
    assert!(all.contains("enter Strikethrough"), "{all}");
    assert!(all.contains("code \"inline code\""), "{all}");
    assert!(all.contains("enter link Inline dest=\"page.md\""), "{all}");
    assert!(
        all.contains("enter link Autolink dest=\"https://example.com/auto\""),
        "{all}"
    );
    assert!(all.contains("code block lang=\"rust\""), "{all}");
    assert!(all.contains("code block lang=\"csharp\""), "{all}");
    assert!(all.contains("enter Subscript"), "{all}");
    assert!(all.contains("enter Superscript"), "{all}");
    assert!(all.contains("enter Ul"), "{all}");
    assert!(all.contains("enter Ol start=1"), "{all}");
    assert!(all.contains("Item task=checked"), "{all}");
    assert!(all.contains("Item task=unchecked"), "{all}");
    assert!(all.contains("enter Quote"), "{all}");
    assert!(all.contains("enter table cols=2 rows=3"), "{all}");
    assert!(all.contains("TableCell th align=default"), "{all}");
    assert!(all.contains("rule"), "{all}");
    assert!(all.contains("code block lang=\"json\""), "{all}");
}

/// A formula that cannot be laid out selects the placeholder path; a valid one
/// selects the typeset path. The element constructors need a UI thread, but the
/// decision is driven by the real layout, which needs none.
#[test]
fn invalid_formula_selects_the_fallback_path() {
    use ratex_types::color::Color;
    use ratex_types::math_style::MathStyle;

    let error = match crate::math::layout(r"\frac{1}{", 16.0, Color::BLACK, MathStyle::Text) {
        Ok(_) => panic!("an unbalanced formula must not typeset"),
        Err(error) => error,
    };
    assert!(error.contains("parse"), "{error}");

    assert!(
        crate::math::layout("E=mc^2", 16.0, Color::BLACK, MathStyle::Text).is_ok(),
        "a valid formula must typeset"
    );
}

/// Display math spans several lines; the `=` has to stay on a content line because a
/// line that is only `=` is a setext heading underline in CommonMark, not formula
/// content.
#[test]
fn parses_multiline_matrix_display_math() {
    let all = joined(&trace(
        r"$$
\begin{pmatrix} a & b \\ c & d \end{pmatrix}
\begin{pmatrix} x \\ y \end{pmatrix} =
\begin{pmatrix} ax + by \\ cx + dy \end{pmatrix}
$$
",
    ));
    assert!(all.contains("enter DisplayMath"), "{all}");
    assert!(!all.contains("enter heading"), "{all}");
}

/// `$$...$$` is the whole content of its paragraph - the shape the driver detects (the
/// paragraph's only content) when it replaces the paragraph with the centred block.
#[test]
fn display_math_is_the_whole_paragraph() {
    let lines = trace("$$\n\\int_0^1 x\\,dx\n$$\n");
    let start = lines
        .iter()
        .position(|line| line.contains("enter Paragraph"))
        .expect("the formula is wrapped in a paragraph");
    let math = lines
        .iter()
        .position(|line| line.contains("enter DisplayMath"))
        .expect("the display math span");
    assert_eq!(math, start + 1, "{lines:?}");
    let math_end = lines
        .iter()
        .position(|line| line.contains("leave MathDisplay"))
        .expect("the display math span closes");
    assert!(
        lines
            .iter()
            .skip(start + 1)
            .take_while(|line| !line.contains("leave Paragraph"))
            .all(|line| line.contains("Math") || line.trim_start().starts_with("math ")),
        "{lines:?}"
    );
    assert!(
        lines
            .get(math_end + 1)
            .is_some_and(|line| line.contains("leave Paragraph")),
        "{lines:?}"
    );
}
