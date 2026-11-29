//! The XAML `MarkdownTextBlock` control.
//!
//! The control builds a real XAML element tree (`RichTextBlock` with runs, images, tables,
//! …) from the shared md4c callback stream. Everything specific to that renderer lives
//! under this module; the parser, syntax highlighter, link event and metadata plumbing are
//! shared with `MarkdownView`.

pub(crate) mod control;
pub(crate) mod elements;
pub(crate) mod properties;
pub(crate) mod renderer;
pub(crate) mod state;

pub(crate) mod parse;
