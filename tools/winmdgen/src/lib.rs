//! `winmdgen`: compiles the component's IDL into a WinRT `.winmd` by writing the
//! metadata directly (windows-metadata), including the runtimeclass member rows that
//! midlrt emits and windows-rdl does not.
//!
//! The parser (`idl`) accepts the MIDL 3 grammar used by the MIDL language server
//! (namespaces, runtimeclasses, interfaces, delegates, enums, structs, typedefs, API
//! contracts, attributes with named and `System.Type` arguments, generics, arrays,
//! `out`/`ref` parameters, preprocessor lines, imports and comments). Documentation
//! comments can also be written as IntelliSense XML; see [`docs`]. The emitter writes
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

pub mod docs;
pub mod emit;
pub mod guid;
pub mod idl;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub use emit::generate;

/// Compiles IDL and optionally writes its documentation XML.
pub fn generate_with_docs(
    idl_path: &Path,
    output_path: &Path,
    references: &[PathBuf],
    docs_path: Option<&Path>,
    docs_options: &docs::DocOptions,
) -> Result<(), String> {
    let source = std::fs::read_to_string(idl_path)
        .map_err(|error| format!("cannot read `{}`: {error}", idl_path.display()))?;
    let idl = idl::parse(&source).map_err(|error| format!("{}: {error}", idl_path.display()))?;
    emit::generate_from_idl(&idl, idl_path, output_path, references)?;
    if let Some(docs_path) = docs_path {
        let mut options = docs_options.clone();
        if options.assembly_name.is_none() {
            options.assembly_name = output_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_owned);
        }
        docs::write(&idl, docs_path, &options)?;
    }
    Ok(())
}

/// Compiles several IDL files into one metadata assembly.  Imports are ignored
/// because every referenced local type is supplied by the other input files and
/// external types come from the reference winmds.
pub fn generate_many_with_docs(
    idl_paths: &[PathBuf],
    output_path: &Path,
    references: &[PathBuf],
    docs_path: Option<&Path>,
    docs_options: &docs::DocOptions,
) -> Result<(), String> {
    let (idl, sources) = load_component(idl_paths)?;
    let label = idl_paths
        .first()
        .map(PathBuf::as_path)
        .unwrap_or_else(|| Path::new("<inputs>"));
    emit::generate_from_idl_with_sources(&idl, label, output_path, references, &sources)?;
    if let Some(docs_path) = docs_path {
        let mut options = docs_options.clone();
        if options.assembly_name.is_none() {
            options.assembly_name = output_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_owned);
        }
        docs::write(&idl, docs_path, &options)?;
    }
    Ok(())
}

fn load_component(
    idl_paths: &[PathBuf],
) -> Result<(idl::Idl, HashMap<(String, String), String>), String> {
    let mut namespaces = Vec::new();
    let mut sources = HashMap::new();
    for idl_path in idl_paths {
        let source = std::fs::read_to_string(idl_path)
            .map_err(|error| format!("cannot read `{}`: {error}", idl_path.display()))?;
        let idl =
            idl::parse(&source).map_err(|error| format!("{}: {error}", idl_path.display()))?;
        let file_name = idl_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        for namespace in &idl.namespaces {
            for class in &namespace.classes {
                sources.insert(
                    (namespace.name.clone(), class.name.clone()),
                    file_name.clone(),
                );
            }
            for interface in &namespace.interfaces {
                sources.insert(
                    (namespace.name.clone(), interface.name.clone()),
                    file_name.clone(),
                );
            }
            for delegate in &namespace.delegates {
                sources.insert(
                    (namespace.name.clone(), delegate.name.clone()),
                    file_name.clone(),
                );
            }
        }
        namespaces.extend(idl.namespaces);
    }
    let mut idl = idl::Idl {
        imports: Vec::new(),
        namespaces: merge_namespaces(namespaces),
    };
    clear_imports(&mut idl.namespaces);
    Ok((idl, sources))
}

fn clear_imports(namespaces: &mut [idl::Namespace]) {
    for namespace in namespaces {
        namespace.imports.clear();
        clear_imports(&mut namespace.namespaces);
    }
}

/// Writes one documentation XML for several IDL files of the same component.
pub fn generate_docs(
    idl_paths: &[PathBuf],
    output_path: &Path,
    docs_options: &docs::DocOptions,
) -> Result<(), String> {
    let (idl, _) = load_component(idl_paths)?;
    let mut options = docs_options.clone();
    if options.assembly_name.is_none() {
        options.assembly_name = output_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_owned);
    }
    docs::write(&idl, output_path, &options)
}

/// Merges same-named namespaces so member IDs can qualify every local type.
fn merge_namespaces(namespaces: Vec<idl::Namespace>) -> Vec<idl::Namespace> {
    let mut merged: Vec<idl::Namespace> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for namespace in namespaces {
        let Some(&position) = positions.get(&namespace.name) else {
            positions.insert(namespace.name.clone(), merged.len());
            merged.push(namespace);
            continue;
        };
        let existing = &mut merged[position];
        existing.imports.extend(namespace.imports);
        existing.classes.extend(namespace.classes);
        existing.delegates.extend(namespace.delegates);
        existing.interfaces.extend(namespace.interfaces);
        existing.enums.extend(namespace.enums);
        existing.structs.extend(namespace.structs);
        existing.typedefs.extend(namespace.typedefs);
        existing.contracts.extend(namespace.contracts);
        if existing.attrs.is_empty() {
            existing.attrs = namespace.attrs;
        }
        let nested = existing
            .namespaces
            .drain(..)
            .chain(namespace.namespaces)
            .collect();
        existing.namespaces = merge_namespaces(nested);
    }
    merged
}
