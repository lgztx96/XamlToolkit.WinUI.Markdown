# Local patches to `windows-metadata` 0.101.1

This copy is vendored (see the `[patch.crates-io]` entries in
`winui-markdown/Cargo.toml` and `tools/winmdgen/Cargo.toml`) with one small fix.
It is a candidate for an upstream PR; only the metadata **writer** is affected.

## Module row name (`src/writer/file/mod.rs`)

`File::new(name)` uses the same string for the assembly and the module. A WinRT
component's assembly name is extensionless, but its `.winmd` module row must match the
output file name (`Contoso.winmd`); C++/WinRT rejects a file whose module name does not
match. `module_name()` lets `winmdgen` set the module row after choosing the output path.

The `System.Type` named-attribute, generic event-row, and generic type-reference fixes
that this copy previously carried are included in upstream 0.101.1.
