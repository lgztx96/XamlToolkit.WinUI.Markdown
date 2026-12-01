//! UTF-16 port of remend 1.5.1.
//!
//! All positions and offsets are UTF-16 code units, matching JavaScript
//! strings. The input may contain lone surrogates.

#![deny(unsafe_code)]

pub mod code_block_utils;
pub mod comparison;
pub mod emphasis;
pub mod html_tag;
pub mod inline_block;
pub mod inline_code;
pub mod katex;
pub mod link_image;
pub mod scan;
pub mod setext;
pub mod single_tilde;
pub mod text;
pub mod utils;

use crate::emphasis::{EmphasisFlags, handle_incomplete_emphasis};
use crate::scan::{REGION_PROSE, Scan, in_math_at, is_escaped};

pub use link_image::{INCOMPLETE_IMAGE_PLACEHOLDER, LinkMode};
pub use utils::{is_within_code_block, is_within_link_or_image_url, is_within_math_block};

/// Handler function that transforms text during streaming.
pub trait RemendHandler {
    fn name(&self) -> &str;
    fn priority(&self) -> i32 {
        PRIORITY_DEFAULT
    }
    fn handle(&self, text: &[u16]) -> Vec<u16>;
}

/// Configuration for [`remend_with_options`].
pub struct RemendOptions {
    pub bold: bool,
    pub bold_italic: bool,
    pub comparison_operators: bool,
    pub handlers: Vec<Box<dyn RemendHandler>>,
    pub html_tags: bool,
    pub images: bool,
    pub inline_code: bool,
    pub inline_katex: bool,
    pub italic: bool,
    pub katex: bool,
    pub link_mode: LinkMode,
    pub links: bool,
    pub setext_headings: bool,
    pub single_tilde: bool,
    pub strikethrough: bool,
}

impl Default for RemendOptions {
    fn default() -> Self {
        Self {
            bold: true,
            bold_italic: true,
            comparison_operators: true,
            handlers: Vec::new(),
            html_tags: true,
            images: true,
            inline_code: true,
            inline_katex: false,
            italic: true,
            katex: true,
            link_mode: LinkMode::Protocol,
            links: true,
            setext_headings: true,
            single_tilde: true,
            strikethrough: true,
        }
    }
}

pub const PRIORITY_SINGLE_TILDE: i32 = 0;
pub const PRIORITY_COMPARISON_OPERATORS: i32 = 5;
pub const PRIORITY_HTML_TAGS: i32 = 10;
pub const PRIORITY_SETEXT_HEADINGS: i32 = 15;
pub const PRIORITY_LINKS: i32 = 20;
pub const PRIORITY_EMPHASIS: i32 = 30;
pub const PRIORITY_INLINE_CODE: i32 = 50;
pub const PRIORITY_KATEX: i32 = 70;
pub const PRIORITY_INLINE_KATEX: i32 = 75;
pub const PRIORITY_DEFAULT: i32 = 100;

enum Builtin<'a> {
    SingleTilde,
    Comparison,
    HtmlTags,
    Setext,
    Links {
        mode: LinkMode,
        close_inline_code: bool,
    },
    Emphasis(EmphasisFlags),
    InlineCode,
    Katex,
    InlineKatex,
    Custom(&'a dyn RemendHandler),
}

struct Entry<'a> {
    priority: i32,
    handler: Builtin<'a>,
    early_return: bool,
}

impl Entry<'_> {
    fn handle(&self, text: &[u16]) -> Vec<u16> {
        match &self.handler {
            Builtin::SingleTilde => single_tilde::handle_single_tilde_escape(text),
            Builtin::Comparison => comparison::handle_comparison_operators(text),
            Builtin::HtmlTags => html_tag::handle_incomplete_html_tag(text),
            Builtin::Setext => setext::handle_incomplete_setext_heading(text),
            Builtin::Links {
                mode,
                close_inline_code,
            } => link_image::handle_incomplete_links_and_images(text, *mode, *close_inline_code),
            Builtin::Emphasis(flags) => handle_incomplete_emphasis(text, *flags),
            Builtin::InlineCode => inline_code::handle_incomplete_inline_code(text),
            Builtin::Katex => katex::handle_incomplete_block_katex(text),
            Builtin::InlineKatex => katex::handle_incomplete_inline_katex(text),
            Builtin::Custom(handler) => handler.handle(text),
        }
    }
}

fn enabled(option: bool) -> bool {
    option
}

fn build_entries<'a>(options: &'a RemendOptions) -> Vec<Entry<'a>> {
    let link_mode = options.link_mode;
    let emphasis_flags = EmphasisFlags {
        bold: options.bold,
        bold_italic: options.bold_italic,
        inline_code: options.inline_code,
        inline_math: options.inline_katex,
        italic: options.italic,
        strikethrough: options.strikethrough,
    };
    let mut entries = Vec::new();
    let mut push = |priority, handler, early_return| {
        entries.push(Entry {
            priority,
            handler,
            early_return,
        });
    };

    if enabled(options.single_tilde) {
        push(PRIORITY_SINGLE_TILDE, Builtin::SingleTilde, false);
    }
    if enabled(options.comparison_operators) {
        push(PRIORITY_COMPARISON_OPERATORS, Builtin::Comparison, false);
    }
    if enabled(options.html_tags) {
        push(PRIORITY_HTML_TAGS, Builtin::HtmlTags, false);
    }
    if enabled(options.setext_headings) {
        push(PRIORITY_SETEXT_HEADINGS, Builtin::Setext, false);
    }
    if enabled(options.links) || enabled(options.images) {
        push(
            PRIORITY_LINKS,
            Builtin::Links {
                mode: link_mode,
                close_inline_code: emphasis_flags.inline_code,
            },
            link_mode == LinkMode::Protocol,
        );
    }
    if emphasis_flags.bold
        || emphasis_flags.bold_italic
        || emphasis_flags.italic
        || emphasis_flags.strikethrough
    {
        push(PRIORITY_EMPHASIS, Builtin::Emphasis(emphasis_flags), false);
    }
    if enabled(options.inline_code) {
        push(PRIORITY_INLINE_CODE, Builtin::InlineCode, false);
    }
    if enabled(options.katex) {
        push(PRIORITY_KATEX, Builtin::Katex, false);
    }
    if options.inline_katex {
        push(PRIORITY_INLINE_KATEX, Builtin::InlineKatex, false);
    }
    if !options.handlers.is_empty() {
        for handler in &options.handlers {
            entries.push(Entry {
                priority: handler.priority(),
                handler: Builtin::Custom(handler.as_ref()),
                early_return: false,
            });
        }
    }

    entries.sort_by_key(|entry| entry.priority);
    entries
}

fn ends_with_incomplete_placeholder(text: &[u16]) -> bool {
    crate::text::ends_with_ascii(text, b"](streamdown:incomplete-link)")
        || crate::text::ends_with_ascii(
            text,
            format!("]({INCOMPLETE_IMAGE_PLACEHOLDER})").as_bytes(),
        )
}

fn strip_one_trailing_space(text: &mut Vec<u16>) {
    if text.last() == Some(&(b' ' as u16))
        && (text.len() < 2 || text[text.len() - 2] != b' ' as u16)
    {
        text.pop();
    }
}

fn run_handlers(entries: &[Entry<'_>], input: &[u16]) -> Vec<u16> {
    let mut output = input.to_vec();
    for entry in entries {
        output = entry.handle(&output);
        if entry.early_return && ends_with_incomplete_placeholder(&output) {
            return output;
        }
    }
    strip_one_trailing_space(&mut output);
    output
}

fn is_trailing_escape(text: &[u16]) -> bool {
    let Some(last) = text.len().checked_sub(1) else {
        return false;
    };
    if text[last] != b'\\' as u16 || is_escaped(text, last) {
        return false;
    }
    let scan = Scan::new(text);
    scan.regions[last] == REGION_PROSE && !in_math_at(&scan, last, true)
}

/// Heals incomplete Markdown with the default options.
pub fn remend(text: &[u16]) -> Vec<u16> {
    remend_with_options(text, &RemendOptions::default())
}

/// Heals incomplete Markdown with explicit options.
pub fn remend_with_options(text: &[u16], options: &RemendOptions) -> Vec<u16> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut result = text.to_vec();
    strip_one_trailing_space(&mut result);
    let entries = build_entries(options);

    if !is_trailing_escape(&result) {
        return run_handlers(&entries, &result);
    }

    let mut escaped = result.clone();
    escaped.push(b'\\' as u16);
    let healed = run_handlers(&entries, &escaped);
    if healed == escaped { result } else { healed }
}

/// Convenience for tests and callers holding an ASCII string.
pub fn remend_ascii(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16(&remend(&units)).expect("ASCII input stays valid UTF-16")
}

/// True when an image URL is remend's streaming placeholder.
pub fn is_incomplete_image_placeholder(url: &str) -> bool {
    url == INCOMPLETE_IMAGE_PLACEHOLDER
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Vec<u16> {
        value.encode_utf16().collect()
    }

    fn string(value: &[u16]) -> String {
        String::from_utf16(value).unwrap()
    }

    #[test]
    fn default_pipeline_closes_incomplete_markup() {
        assert_eq!(string(&remend(&text("A **partial"))), "A **partial**");
    }

    #[test]
    fn text_only_heals_a_linked_incomplete_image() {
        let options = RemendOptions {
            link_mode: LinkMode::TextOnly,
            ..RemendOptions::default()
        };
        let output = remend_with_options(&text("[![logo](https://example.com/lo"), &options);
        assert_eq!(string(&output), "![logo](streamdown:incomplete-image)");
    }

    #[test]
    fn complete_text_is_unchanged() {
        let input = "# Finished\n\nA **complete** paragraph.\n";
        assert_eq!(remend(&text(input)), text(input));
    }
}
