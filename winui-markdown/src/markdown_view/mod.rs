//! The Direct2D `MarkdownView` control.
//!
//! Parse with the shared md4c layer, lay text out with DirectWrite, paint through Direct2D into
//! a composition drawing surface. `Append` runs remend over each appended source snapshot
//! before parsing, so an incomplete response renders as if its emphasis/code/links were
//! already closed. Renders are coalesced at display rate, while the accumulated raw
//! stream is published to `Text` no more than once per 100 ms (with a trailing update)
//! so a multi-megabyte stream does not copy itself into the dependency property per frame.

pub(crate) mod assets;
pub(crate) mod automation;
pub(crate) mod automation_offsets;
pub(crate) mod control;
pub(crate) mod document;
pub(crate) mod dwrite_text;
pub(crate) mod html;
pub(crate) mod image_source;
pub(crate) mod layout;
pub(crate) mod properties;
pub(crate) mod renderer;
pub(crate) mod selection;
pub(crate) mod state;
mod statics;
pub(crate) mod streaming;
pub(crate) mod theme;
