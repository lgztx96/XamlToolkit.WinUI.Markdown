//! `winmdgen`: compiles the component's IDL into a WinRT `.winmd` by writing the
//! metadata directly (windows-metadata), including the runtimeclass member rows that
//! midlrt emits and windows-rdl does not.
//!
//! The parser (`idl`) accepts the MIDL 3 grammar used by the MIDL language server
//! (namespaces, runtimeclasses, interfaces, delegates, enums, structs, typedefs, API
//! contracts, attributes with named and `System.Type` arguments, generics, arrays,
//! `out`/`ref` parameters, preprocessor lines, imports and comments). The emitter writes
//! one namespace per file: runtimeclasses (with generated default/statics/factory
//! interfaces), standalone interfaces, delegates, enums and structs. Typedefs are
//! resolved in type positions; API contracts produce no metadata rows, and `requires`
//! clauses are validated but emit no rows. Static runtimeclasses become abstract sealed
//! classes. Generic type *definitions* are parsed but not yet emitted. `import`
//! declarations are retained in the AST, but the emitter rejects them: it compiles a
//! single file, with external types coming from reference winmds.
//!
//! Interfaces and delegates get MIDLRT-compatible GUIDs derived from their ABI signature;
//! an explicit `[uuid("…")]` is preserved instead of deriving one. Compiler-synthesized
//! interface names and IIDs can be controlled with `[interface_name]`, `[static_name]`
//! and `[constructor_name]`; `interface_name`/`static_name` also work on member groups to
//! split members into additional interfaces. User-defined generic type definitions remain
//! unsupported; instantiations of external generic types are fine.

pub mod emit;
pub mod guid;
pub mod idl;

pub use emit::generate;
