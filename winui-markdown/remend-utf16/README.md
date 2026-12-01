# remend-utf16

A UTF-16 port of [remend 1.5.1](https://github.com/vercel/streamdown/tree/main/packages/remend).

`remend` heals Markdown that is still streaming: it closes emphasis and code
spans, converts unfinished links and images into safe placeholders, and protects
partial setext headings and comparison operators.

This port operates directly on `&[u16]` and returns `Vec<u16>`. All offsets are
UTF-16 code units, matching JavaScript strings. It never converts through UTF-8,
so surrogate pairs that a stream splits across chunks remain intact and lone
surrogates are preserved. That also makes the API a direct fit for WinRT
HSTRINGs and DirectWrite text offsets.

Unicode general categories for the `\p{L}`, `\p{N}`, `\p{P}` and `\p{S}` checks
come from `unicode-properties`.

## License

Apache-2.0. See `LICENSE-APACHE` and `NOTICE`. This crate is derived from
remend, Copyright 2023 Vercel, Inc.