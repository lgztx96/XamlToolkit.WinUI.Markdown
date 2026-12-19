#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

mod activation;
#[allow(
    non_snake_case,
    non_upper_case_globals,
    non_camel_case_types,
    dead_code,
    unused_variables,
    clippy::all
)]
#[rustfmt::skip]
mod bindings;
#[allow(
    non_snake_case,
    non_upper_case_globals,
    non_camel_case_types,
    dead_code,
    clippy::all
)]
mod delegate_bindings;
mod etw;
mod event;
mod extension;
mod highlight;
mod image_loader;
mod local;
mod markdown_parse;
mod markdown_text_block;
mod markdown_view;
mod math;
#[cfg(feature = "mermaid")]
mod mermaid;
mod registration;
mod tracker;
mod ui_thread;
mod winrt;
mod xaml;

// The shared modules (events, images, math, mermaid) refer to the XAML control's modules
// through these crate-root paths.
pub(crate) use markdown_text_block::{control, elements, parse, properties, renderer, state};
