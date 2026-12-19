# Highlight subset

Sources for `../highlight-subset.zst`, the syntax highlighting registry the control
loads at runtime: 36 grammars and 4 themes, replacing giallo's 261-grammar builtin
(~30 MB / 27 ms on first highlight, against a few MB / ms for this subset).

The JSON files are verbatim copies from antfu/textmate-grammars-themes
(`packages/tm-grammars/grammars`, `packages/tm-themes/themes`) at commit
`8f1828ebccc57930cf0adde9b35ae929584fe191`, MIT licensed.

Regenerate (writes `../highlight-subset.zst`; the dump must be taken before any
`link_grammars`, which `Registry::load` does on load):

```
cargo run --release --manifest-path tools/highlight-subset/Cargo.toml
```
