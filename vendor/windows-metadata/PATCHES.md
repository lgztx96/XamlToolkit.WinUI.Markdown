# Local patches to `windows-metadata` 0.100.0

This copy is vendored (see the `[patch.crates-io]` entries in
`winui-markdown/Cargo.toml` and `tools/winmdgen/Cargo.toml`) with three small fixes.
All of them are candidates for an upstream PR; only the metadata **writer** is affected.

## 1. `System.Type` in named attribute arguments (`src/ty.rs`)

`Type::code()` had no case for class types, so writing a named attribute argument of type
`System.Type` panicked. It now returns `0x50` (`SERIALIZATION_TYPE_TYPE`, ECMA-335
II.23.1.16), which is the format `[TemplatePart(Name = …, Type = …)]` needs.

## 2. Generic type references resolve their assembly (`src/reader/index.rs`)

The reference index stores type names with the generic arity trimmed
(`EventHandler`1` → `EventHandler`), but `get`/`assembly_name` looked up the
arity-qualified name the writer produces. Generic references therefore lost their
`AssemblyRef` (the writer fell back to a module-local scope), and `EventHandler<T>` /
`TypedEventHandler<…>` could not be resolved by consumers (CsWinRT: “type could not be
found”). Both lookups now trim the queried name too.

## 3. Event rows keep the generic instantiation (`src/writer/file/mod.rs`)

`Event()` wrote the bare delegate `TypeRef` for the event row, dropping the type
arguments (`Windows.Foundation.EventHandler` instead of `…EventHandler`1<…>`). The row now
uses a `TypeSpec` for generic handlers, as midlrt does.
