//! Emits a WinRT `.winmd` from the parsed IDL.
//!
//! Unlike an interface-only compiler, a runtimeclass gets its members twice, exactly as
//! midlrt does: once on the generated default interface and once as class-level rows
//! (midlrt's "runtimeclass members"). The class rows are what the XAML markup compiler
//! reads for `<Setter Property="…">`; interfaces are what projections (CsWinRT,
//! windows-bindgen) consume.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows_metadata as metadata;
use windows_metadata::reader::{Index, TypeCategory};
use windows_metadata::writer;
use windows_metadata::HasAttributes;

use crate::guid;
use crate::idl::{
    self, AttrArg, Attribute, Class, Ctor, Delegate, Enum, Interface, Member, Param, Struct,
    TypeSpec,
};

const VERSION: u32 = 1;
const THREADING_BOTH: i32 = 3;
const MARSHALING_AGILE: i32 = 2;

pub fn generate(idl_path: &Path, output_path: &Path, references: &[PathBuf]) -> Result<(), String> {
    let source = std::fs::read_to_string(idl_path)
        .map_err(|error| format!("cannot read `{}`: {error}", idl_path.display()))?;
    let idl = idl::parse(&source).map_err(|error| format!("{}: {error}", idl_path.display()))?;
    generate_from_idl(&idl, idl_path, output_path, references)
}

/// Emits `idl` to `output_path`; the parsed model is supplied by the caller so the same
/// parse can also feed the documentation writer.
pub fn generate_from_idl(
    idl: &idl::Idl,
    idl_path: &Path,
    output_path: &Path,
    references: &[PathBuf],
) -> Result<(), String> {
    let source_file = idl_path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned);
    generate_from_idl_inner(
        idl,
        idl_path,
        output_path,
        references,
        None,
        source_file.as_deref(),
    )
}

pub(crate) fn generate_from_idl_with_sources(
    idl: &idl::Idl,
    idl_path: &Path,
    output_path: &Path,
    references: &[PathBuf],
    source_files: &HashMap<(String, String), String>,
) -> Result<(), String> {
    generate_from_idl_inner(
        idl,
        idl_path,
        output_path,
        references,
        Some(source_files),
        None,
    )
}

fn generate_from_idl_inner(
    idl: &idl::Idl,
    idl_path: &Path,
    output_path: &Path,
    references: &[PathBuf],
    source_files: Option<&HashMap<(String, String), String>>,
    default_source_file: Option<&str>,
) -> Result<(), String> {
    if idl.namespaces.is_empty() {
        return Err(format!(
            "{}: the IDL declares no namespace",
            idl_path.display()
        ));
    }
    if let Some(import) = idl.imports.first() {
        return Err(format!(
            "{}: `import \"{import}\"` is not resolved; give the referenced metadata as a reference winmd instead",
            idl_path.display()
        ));
    }
    for namespace in &idl.namespaces {
        if let Some(import) = namespace.imports.first() {
            return Err(format!(
                "{}: `import \"{import}\"` is not resolved; give the referenced metadata as a reference winmd instead",
                idl_path.display()
            ));
        }
        if !namespace.namespaces.is_empty() {
            return Err(format!(
                "{}: nested namespace declarations are not supported; use a dotted namespace name (`namespace {}.{}`) instead",
                idl_path.display(),
                namespace.name,
                namespace.namespaces[0].name
            ));
        }
    }
    let assembly = output_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| format!("invalid output path `{}`", output_path.display()))?
        .to_string();

    let files = read_files(references)?;
    let mut index = Index::new(files);
    let files = read_files(references)?;
    let mut out = writer::File::new(&assembly);
    out.set_reference(Index::new(files));
    // WinRT metadata names the module after the `.winmd` file; C++/WinRT rejects a
    // file whose name does not match the Module row.
    let module = output_path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{assembly}.winmd"));
    out.module_name(&module);

    let local_types = local_type_map(idl);
    for namespace in &idl.namespaces {
        let mut emitter = Emitter {
            out,
            namespace,
            namespace_name: &namespace.name,
            index,
            typedefs: namespace
                .typedefs
                .iter()
                .map(|typedef| (typedef.name.as_str(), &typedef.ty))
                .collect(),
            local_types: &local_types,
            source_files,
            default_source_file,
        };
        emitter.emit()?;
        out = emitter.out;
        index = emitter.index;
    }

    std::fs::write(output_path, out.into_stream())
        .map_err(|error| format!("cannot write `{}`: {error}", output_path.display()))
}

fn local_type_map(idl: &idl::Idl) -> HashMap<String, HashMap<String, TypeCategory>> {
    let mut map: HashMap<String, HashMap<String, TypeCategory>> = HashMap::new();
    for namespace in &idl.namespaces {
        let entry = map.entry(namespace.name.clone()).or_default();
        for interface in &namespace.interfaces {
            entry.insert(interface.name.clone(), TypeCategory::Interface);
        }
        for class in &namespace.classes {
            entry.insert(class.name.clone(), TypeCategory::Class);
        }
        for delegate in &namespace.delegates {
            entry.insert(delegate.name.clone(), TypeCategory::Delegate);
        }
        for structure in &namespace.structs {
            entry.insert(structure.name.clone(), TypeCategory::Struct);
        }
        for enumeration in &namespace.enums {
            entry.insert(enumeration.name.clone(), TypeCategory::Enum);
        }
    }
    map
}

fn read_files(paths: &[PathBuf]) -> Result<Vec<metadata::reader::File>, String> {
    paths
        .iter()
        .map(|path| {
            metadata::reader::File::read(path)
                .ok_or_else(|| format!("cannot read reference metadata `{}`", path.display()))
        })
        .collect()
}

struct Emitter<'a> {
    out: writer::File,
    namespace: &'a idl::Namespace,
    namespace_name: &'a str,
    index: Index,
    typedefs: HashMap<&'a str, &'a TypeSpec>,
    local_types: &'a HashMap<String, HashMap<String, TypeCategory>>,
    source_files: Option<&'a HashMap<(String, String), String>>,
    default_source_file: Option<&'a str>,
}

/// The signature-relevant part of a method, kept for GUID derivation.
type GuidMethod = (String, Vec<metadata::Type>, Vec<bool>, metadata::Type, bool);

struct RefAttribute {
    namespace: String,
    name: String,
    signature: metadata::Signature,
    values: Vec<(String, metadata::Value)>,
}

struct RefParam {
    name: String,
    flags: metadata::ParamAttributes,
}

struct RefMethod {
    name: String,
    signature: metadata::Signature,
    flags: metadata::MethodAttributes,
    attrs: Vec<RefAttribute>,
    params: Vec<RefParam>,
}

struct RefProperty {
    name: String,
    ty: metadata::Type,
    getter: Option<String>,
    setter: Option<String>,
}

struct RefEvent {
    name: String,
    ty: metadata::Type,
    adder: Option<String>,
    remover: Option<String>,
}

#[derive(Default)]
struct ExternalInterface {
    methods: Vec<RefMethod>,
    properties: Vec<RefProperty>,
    events: Vec<RefEvent>,
}

fn ref_attributes<'a, R: HasAttributes<'a>>(row: &R) -> Vec<RefAttribute> {
    row.attributes()
        .map(|attr| RefAttribute {
            namespace: attr.namespace().to_string(),
            name: attr.name().to_string(),
            signature: attr.ctor().signature(&[]),
            values: attr.value(),
        })
        .collect()
}

impl Emitter<'_> {
    fn emit(&mut self) -> Result<(), String> {
        self.check_duplicate_types()?;

        // Delegates first: interfaces and classes below may reference them.
        let delegates = self.namespace.delegates.clone();
        for delegate in &delegates {
            self.delegate(delegate)?;
        }
        let enums = self.namespace.enums.clone();
        for value in &enums {
            self.enum_type(value)?;
        }
        let structs = self.namespace.structs.clone();
        for value in &structs {
            self.struct_type(value)?;
        }
        let interfaces = self.namespace.interfaces.clone();
        for interface in &interfaces {
            self.declared_interface(interface)?;
        }
        let classes = self.namespace.classes.clone();
        for class in &classes {
            self.class(class)?;
        }
        Ok(())
    }

    /// Metadata has no overloading of type names. `#if` branches that the parser treats
    /// as trivia can otherwise declare the same runtimeclass twice.
    fn check_duplicate_types(&self) -> Result<(), String> {
        let mut names = std::collections::HashSet::new();
        let declarations = self
            .namespace
            .classes
            .iter()
            .map(|value| value.name.as_str())
            .chain(
                self.namespace
                    .delegates
                    .iter()
                    .map(|value| value.name.as_str()),
            )
            .chain(
                self.namespace
                    .interfaces
                    .iter()
                    .map(|value| value.name.as_str()),
            )
            .chain(self.namespace.enums.iter().map(|value| value.name.as_str()))
            .chain(
                self.namespace
                    .structs
                    .iter()
                    .map(|value| value.name.as_str()),
            )
            .chain(
                self.namespace
                    .typedefs
                    .iter()
                    .map(|value| value.name.as_str()),
            );
        for name in declarations {
            if !names.insert(name) {
                return Err(format!(
                    "type `{name}` is declared more than once in namespace `{}`",
                    self.namespace_name
                ));
            }
        }
        Ok(())
    }

    // --- types ------------------------------------------------------------------

    fn resolve(&self, spec: &TypeSpec) -> Result<metadata::Type, String> {
        self.resolve_at(spec, 0)
    }

    fn resolve_at(&self, spec: &TypeSpec, depth: usize) -> Result<metadata::Type, String> {
        if depth > 64 {
            return Err(format!("type `{}` is recursively defined", spec.name));
        }
        if spec.array {
            let element = TypeSpec {
                array: false,
                ..spec.clone()
            };
            let element = self.resolve_at(&element, depth + 1)?;
            return Ok(metadata::Type::Array(Box::new(element)));
        }

        if let Some(underlying) = self.typedef(&spec.name) {
            if !spec.generics.is_empty() {
                return Err(format!("typedef `{}` takes no type arguments", spec.name));
            }
            return self.resolve_at(underlying, depth + 1);
        }

        use metadata::Type;
        let generics: Vec<Type> = spec
            .generics
            .iter()
            .map(|generic| self.resolve_at(generic, depth + 1))
            .collect::<Result<_, _>>()?;
        let builtin = match spec.name.as_str() {
            "Void" | "void" => Some(Type::Void),
            "Boolean" | "bool" => Some(Type::Bool),
            "Int8" => Some(Type::I8),
            "UInt8" => Some(Type::U8),
            "Int16" => Some(Type::I16),
            "UInt16" => Some(Type::U16),
            "Int32" => Some(Type::I32),
            "UInt32" => Some(Type::U32),
            "Int64" => Some(Type::I64),
            "UInt64" => Some(Type::U64),
            "Single" => Some(Type::F32),
            "Double" => Some(Type::F64),
            "Char" | "Char16" => Some(Type::Char),
            "String" => Some(Type::String),
            "Object" | "IInspectable" => Some(Type::Object),
            "HResult" => Some(Type::I32),
            "Guid" => Some(Type::value_named("System", "Guid")),
            _ => None,
        };
        if let Some(builtin) = builtin {
            if !generics.is_empty() {
                return Err(format!("`{}` cannot take type arguments", spec.name));
            }
            return Ok(builtin);
        }

        let (namespace, name) = self.split_name(&spec.name);
        if let Some(category) = self.local_category_in(&namespace, &name) {
            if matches!(category, TypeCategory::Class) && !generics.is_empty() {
                return Err(format!("generic class `{}` is not supported", spec.name));
            }
            let type_name = metadata::TypeName {
                namespace,
                name,
                generics,
            };
            return Ok(match category {
                TypeCategory::Struct | TypeCategory::Enum => Type::ValueName(type_name),
                _ => Type::ClassName(type_name),
            });
        }

        let category = self
            .index
            .get(&namespace, &name)
            .next()
            .map(|def| def.category())
            .ok_or_else(|| format!("type `{}` is not in the reference metadata", spec.name))?;
        let type_name = metadata::TypeName {
            namespace,
            name,
            generics,
        };
        Ok(match category {
            TypeCategory::Struct | TypeCategory::Enum => Type::ValueName(type_name),
            _ => Type::ClassName(type_name),
        })
    }

    /// Resolves a type that must name a class or interface (bases and `extends` lists).
    fn resolve_category(
        &self,
        spec: &TypeSpec,
    ) -> Result<(metadata::TypeName, TypeCategory), String> {
        if spec.array {
            return Err(format!("`{}` is not a class or interface", spec.name));
        }
        if let Some(underlying) = self.typedef(&spec.name) {
            return self.resolve_category(underlying);
        }
        if spec.name == "System.Object" {
            return Ok((
                metadata::TypeName::named("System", "Object"),
                TypeCategory::Class,
            ));
        }
        let (namespace, name) = self.split_name(&spec.name);
        let category = match self.local_category_in(&namespace, &name) {
            Some(category) => category,
            None => self
                .index
                .get(&namespace, &name)
                .next()
                .map(|def| def.category())
                .ok_or_else(|| format!("type `{}` is not in the reference metadata", spec.name))?,
        };
        let generics = spec
            .generics
            .iter()
            .map(|generic| self.resolve(generic))
            .collect::<Result<Vec<_>, _>>()?;
        if matches!(category, TypeCategory::Class) && !generics.is_empty() {
            return Err(format!("generic class `{}` is not supported", spec.name));
        }
        Ok((
            metadata::TypeName {
                namespace,
                name,
                generics,
            },
            category,
        ))
    }

    fn split_name(&self, name: &str) -> (String, String) {
        match name.rsplit_once('.') {
            Some((namespace, name)) => (namespace.to_string(), name.to_string()),
            None => {
                // MIDL resolves a handful of unqualified generic contracts from
                // the platform namespaces; IDLs routinely rely on that.
                let namespace = match name {
                    "IVector" | "IVectorView" | "IMap" | "IMapView" | "IIterable" | "IIterator"
                    | "IKeyValuePair" | "IObservableVector" | "IObservableMap" => {
                        Some("Windows.Foundation.Collections")
                    }
                    "IAsyncOperation"
                    | "IAsyncOperationWithProgress"
                    | "IAsyncAction"
                    | "IAsyncActionWithProgress"
                    | "IReference" => Some("Windows.Foundation"),
                    _ => None,
                };
                match namespace {
                    Some(namespace) => (namespace.to_string(), name.to_string()),
                    None => (self.namespace_name.to_string(), name.to_string()),
                }
            }
        }
    }

    fn typedef(&self, name: &str) -> Option<&TypeSpec> {
        let local = name
            .strip_prefix(self.namespace_name)
            .and_then(|rest| rest.strip_prefix('.'))
            .unwrap_or(name);
        if local.contains('.') {
            return None;
        }
        self.typedefs.get(local).cloned()
    }

    fn local_category_in(&self, namespace: &str, name: &str) -> Option<TypeCategory> {
        self.local_types
            .get(namespace)
            .and_then(|types| types.get(name))
            .cloned()
    }

    fn local_category(&self, name: &str) -> Option<TypeCategory> {
        if self
            .namespace
            .interfaces
            .iter()
            .any(|value| value.name == name)
        {
            Some(TypeCategory::Interface)
        } else if self
            .namespace
            .classes
            .iter()
            .any(|value| value.name == name)
        {
            Some(TypeCategory::Class)
        } else if self
            .namespace
            .delegates
            .iter()
            .any(|value| value.name == name)
        {
            Some(TypeCategory::Delegate)
        } else if self
            .namespace
            .structs
            .iter()
            .any(|value| value.name == name)
        {
            Some(TypeCategory::Struct)
        } else if self.namespace.enums.iter().any(|value| value.name == name) {
            Some(TypeCategory::Enum)
        } else {
            None
        }
    }

    fn type_name(&self, name: &str) -> metadata::TypeName {
        metadata::TypeName {
            namespace: self.namespace_name.to_string(),
            name: name.to_string(),
            generics: vec![],
        }
    }

    fn source_file(&self, name: &str) -> Option<String> {
        if let Some(files) = self.source_files {
            if let Some(file) = files.get(&(self.namespace_name.to_string(), name.to_string())) {
                return Some(file.clone());
            }
        }
        self.default_source_file.map(str::to_owned)
    }

    fn system_type(&self) -> metadata::Type {
        metadata::Type::class_named("System", "Type")
    }

    fn event_token(&self) -> metadata::Type {
        metadata::Type::value_named("Windows.Foundation", "EventRegistrationToken")
    }

    // --- attributes -------------------------------------------------------------

    fn attr(
        &mut self,
        target: writer::HasAttribute,
        name: &str,
        types: &[metadata::Type],
        values: Vec<(String, metadata::Value)>,
    ) {
        let typeref = self
            .out
            .TypeRef("Windows.Foundation.Metadata", &format!("{name}Attribute"));
        let signature = metadata::Signature {
            flags: metadata::MethodCallAttributes::HASTHIS,
            return_type: metadata::Type::Void,
            types: types.to_vec(),
        };
        let ctor = self.out.MemberRef(
            ".ctor",
            &signature,
            writer::MemberRefParent::TypeRef(typeref),
        );
        self.out
            .Attribute(target, writer::AttributeType::MemberRef(ctor), &values);
    }

    fn attr_version(&mut self, target: writer::HasAttribute) {
        self.attr(
            target,
            "Version",
            &[metadata::Type::U32],
            vec![(String::new(), metadata::Value::U32(VERSION))],
        );
    }

    fn attr_threading(&mut self, target: writer::HasAttribute) {
        let ty = metadata::Type::value_named("Windows.Foundation.Metadata", "ThreadingModel");
        if let metadata::Type::ValueName(tn) = &ty {
            self.attr(
                target,
                "Threading",
                std::slice::from_ref(&ty),
                vec![(
                    String::new(),
                    metadata::Value::EnumValue(
                        tn.clone(),
                        Box::new(metadata::Value::I32(THREADING_BOTH)),
                    ),
                )],
            );
        }
    }

    fn attr_marshaling(&mut self, target: writer::HasAttribute) {
        let ty = metadata::Type::value_named("Windows.Foundation.Metadata", "MarshalingType");
        if let metadata::Type::ValueName(tn) = &ty {
            self.attr(
                target,
                "MarshalingBehavior",
                std::slice::from_ref(&ty),
                vec![(
                    String::new(),
                    metadata::Value::EnumValue(
                        tn.clone(),
                        Box::new(metadata::Value::I32(MARSHALING_AGILE)),
                    ),
                )],
            );
        }
    }

    fn attr_activatable(&mut self, target: writer::HasAttribute) {
        self.attr(
            target,
            "Activatable",
            &[metadata::Type::U32],
            vec![(String::new(), metadata::Value::U32(VERSION))],
        );
    }

    fn attr_activatable_factory(
        &mut self,
        target: writer::HasAttribute,
        factory: &metadata::TypeName,
    ) {
        self.attr(
            target,
            "Activatable",
            &[self.system_type(), metadata::Type::U32],
            vec![
                (String::new(), metadata::Value::TypeName(factory.clone())),
                (String::new(), metadata::Value::U32(VERSION)),
            ],
        );
    }

    fn attr_composable(&mut self, target: writer::HasAttribute, factory: &metadata::TypeName) {
        let composition =
            metadata::Type::value_named("Windows.Foundation.Metadata", "CompositionType");
        if let metadata::Type::ValueName(tn) = &composition {
            self.attr(
                target,
                "Composable",
                &[self.system_type(), composition.clone(), metadata::Type::U32],
                vec![
                    (String::new(), metadata::Value::TypeName(factory.clone())),
                    (
                        String::new(),
                        metadata::Value::EnumValue(tn.clone(), Box::new(metadata::Value::I32(2))),
                    ),
                    (String::new(), metadata::Value::U32(VERSION)),
                ],
            );
        }
    }

    fn attr_statics(&mut self, target: writer::HasAttribute, statics: &metadata::TypeName) {
        self.attr(
            target,
            "Static",
            &[self.system_type(), metadata::Type::U32],
            vec![
                (String::new(), metadata::Value::TypeName(statics.clone())),
                (String::new(), metadata::Value::U32(VERSION)),
            ],
        );
    }

    fn attr_exclusive_to(&mut self, target: writer::HasAttribute, class: &str) {
        let name = self.type_name(class);
        self.attr(
            target,
            "ExclusiveTo",
            &[self.system_type()],
            vec![(String::new(), metadata::Value::TypeName(name))],
        );
    }

    // --- IDL attributes (including `Type`-valued fields) ------------------------

    fn apply_attributes(
        &mut self,
        target: writer::HasAttribute,
        attrs: &[Attribute],
    ) -> Result<(), String> {
        for attr in attrs {
            self.apply_attribute(target, attr)?;
        }
        Ok(())
    }

    fn apply_attribute(
        &mut self,
        target: writer::HasAttribute,
        attr: &Attribute,
    ) -> Result<(), String> {
        // `[uuid]` and the synthesized-interface naming attributes are MIDL control
        // attributes, not custom metadata attributes. They are handled separately.
        if is_metadata_control_attribute(attr) {
            return Ok(());
        }
        if attr.name.eq_ignore_ascii_case("protected") {
            if !attr.positional.is_empty() || !attr.named.is_empty() {
                return Err("`protected` takes no arguments".to_string());
            }
            let typeref = self
                .out
                .TypeRef("Windows.Foundation.Metadata", "ProtectedAttribute");
            let signature = metadata::Signature {
                flags: metadata::MethodCallAttributes::HASTHIS,
                return_type: metadata::Type::Void,
                types: Vec::new(),
            };
            let ctor = self.out.MemberRef(
                ".ctor",
                &signature,
                writer::MemberRefParent::TypeRef(typeref),
            );
            self.out
                .Attribute(target, writer::AttributeType::MemberRef(ctor), &[]);
            return Ok(());
        }
        let (namespace, name, candidates, fields) = {
            let def = self.find_attribute(&attr.name).ok_or_else(|| {
                format!("attribute `{}` is not in the reference metadata", attr.name)
            })?;
            let namespace = def.namespace().to_string();
            let name = def.name().to_string();
            let candidates: Vec<Vec<metadata::Type>> = def
                .methods()
                .filter(|method| {
                    method.name() == ".ctor"
                        && method.signature(&[]).types.len() == attr.positional.len()
                })
                .map(|method| method.signature(&[]).types)
                .collect();
            let mut fields = Vec::new();
            for field in def.fields() {
                if field.flags().contains(metadata::FieldAttributes::Public) {
                    fields.push((field.name().to_string(), field.ty()));
                }
            }
            (namespace, name, candidates, fields)
        };
        let special_field_name = match attribute_base_name(&attr.name)
            .to_ascii_lowercase()
            .as_str()
        {
            "contentproperty" => Some("Name"),
            "createfromstring" => Some("MethodName"),
            _ => None,
        };
        if let Some(field_name) = special_field_name {
            // MIDL's [contentproperty("Name")] maps to
            // ContentPropertyAttribute, which has a default constructor and a
            // public Name field rather than a one-argument constructor.
            let named = attr
                .named
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(field_name));
            match (attr.positional.len(), named) {
                // The named form `[ContentProperty(Name = "Text")]` runs the generic
                // path below, which emits the same default constructor plus field.
                (0, true) => {}
                (1, false) => {
                    let field_ty = fields
                        .iter()
                        .find(|(name, _)| name == field_name)
                        .map(|(_, ty)| ty.clone())
                        .ok_or_else(|| {
                            format!(
                                "attribute `{}` has no public field `{field_name}`",
                                attr.name
                            )
                        })?;
                    let value = self.attribute_value(&field_ty, &attr.positional[0])?;
                    let typeref = self.out.TypeRef(&namespace, &name);
                    let signature = metadata::Signature {
                        flags: metadata::MethodCallAttributes::HASTHIS,
                        return_type: metadata::Type::Void,
                        types: Vec::new(),
                    };
                    let ctor = self.out.MemberRef(
                        ".ctor",
                        &signature,
                        writer::MemberRefParent::TypeRef(typeref),
                    );
                    self.out.Attribute(
                        target,
                        writer::AttributeType::MemberRef(ctor),
                        &[(field_name.to_string(), value)],
                    );
                    return Ok(());
                }
                _ => {
                    return Err(format!("attribute `{}` expects one argument", attr.name));
                }
            }
        }

        if candidates.is_empty() {
            return Err(format!(
                "attribute `{}` has no constructor with {} argument(s)",
                attr.name,
                attr.positional.len()
            ));
        }

        // Overloads can have the same arity (for example
        // `ContractVersionAttribute(String, UInt32)` and
        // `ContractVersionAttribute(System.Type, UInt32)`); pick the first constructor
        // whose parameter types accept the written arguments.
        let mut last_error = None;
        let mut selected = None;
        for params in candidates {
            match self.attribute_values(attr, &params, &fields) {
                Ok(values) => {
                    selected = Some((params, values));
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let Some((params, values)) = selected else {
            return Err(last_error.unwrap_or_else(|| {
                format!("attribute `{}` has no usable constructor", attr.name)
            }));
        };

        let typeref = self.out.TypeRef(&namespace, &name);
        let signature = metadata::Signature {
            flags: metadata::MethodCallAttributes::HASTHIS,
            return_type: metadata::Type::Void,
            types: params,
        };
        let ctor = self.out.MemberRef(
            ".ctor",
            &signature,
            writer::MemberRefParent::TypeRef(typeref),
        );
        self.out
            .Attribute(target, writer::AttributeType::MemberRef(ctor), &values);
        Ok(())
    }

    fn attribute_values(
        &self,
        attr: &Attribute,
        params: &[metadata::Type],
        fields: &[(String, metadata::Type)],
    ) -> Result<Vec<(String, metadata::Value)>, String> {
        let mut values = Vec::new();
        for (param, arg) in params.iter().zip(&attr.positional) {
            values.push((String::new(), self.attribute_value(param, arg)?));
        }
        for (field_name, arg) in &attr.named {
            let (_, field_ty) = fields
                .iter()
                .find(|(name, _)| name == field_name)
                .ok_or_else(|| {
                    format!(
                        "attribute `{}` has no public field `{field_name}`",
                        attr.name
                    )
                })?;
            values.push((field_name.clone(), self.attribute_value(field_ty, arg)?));
        }
        Ok(values)
    }

    fn find_attribute(&self, name: &str) -> Option<metadata::reader::TypeDef<'_>> {
        let (namespace, base) = match name.rsplit_once('.') {
            Some((namespace, base)) => (Some(namespace), base),
            None => (None, name),
        };
        let mut names = vec![format!("{base}Attribute")];
        let mut capitalized = base.to_string();
        if let Some(first) = capitalized.get_mut(0..1) {
            first.make_ascii_uppercase();
            names.push(format!("{capitalized}Attribute"));
        }
        // MIDL 3 spellings that do not just capitalize the metadata attribute name.
        if let Some(mapped) = match base.to_ascii_lowercase().as_str() {
            "noexcept" => Some("NoExceptionAttribute"),
            "webhosthidden" => Some("WebHostHiddenAttribute"),
            "uuid" => Some("GuidAttribute"),
            "contract" => Some("ContractVersionAttribute"),
            "contractversion" => Some("ContractVersionAttribute"),
            "default" => Some("DefaultAttribute"),
            "contentproperty" => Some("ContentPropertyAttribute"),
            "default_overload" => Some("DefaultOverloadAttribute"),
            "createfromstring" => Some("CreateFromStringAttribute"),
            "bindable" => Some("BindableAttribute"),
            "exclusiveto" => Some("ExclusiveToAttribute"),
            "method_name" => Some("MethodNameAttribute"),
            "deprecated" => Some("DeprecatedAttribute"),
            "flags" => Some("FlagsAttribute"),
            _ => None,
        } {
            names.insert(0, mapped.to_string());
        }
        if let Some(namespace) = namespace {
            return names
                .into_iter()
                .find_map(|name| self.index.get(namespace, &name).next());
        }
        let preferred = match base.to_ascii_lowercase().as_str() {
            "contentproperty" => Some("Windows.UI.Xaml.Markup"),
            "bindable" => Some("Windows.UI.Xaml.Data"),
            _ => None,
        };
        if let Some(namespace) = preferred {
            if let Some(def) = names
                .iter()
                .find_map(|name| self.index.get(namespace, name).next())
            {
                return Some(def);
            }
        }
        for namespace in [
            "Microsoft.UI.Xaml",
            "Microsoft.UI.Xaml.Data",
            "Windows.Foundation.Metadata",
            "Microsoft.UI.Xaml.Markup",
            "Windows.UI.Xaml.Markup",
            "System",
        ] {
            for name in &names {
                if let Some(def) = self.index.get(namespace, name).next() {
                    return Some(def);
                }
            }
        }
        None
    }

    fn attribute_value(
        &self,
        ty: &metadata::Type,
        arg: &AttrArg,
    ) -> Result<metadata::Value, String> {
        match (ty, arg) {
            (metadata::Type::ClassName(tn), AttrArg::Path(spec)) if tn == ("System", "Type") => {
                let (namespace, name) = self.split_name(&spec.name);
                if namespace == self.namespace_name {
                    if self.local_category(&name).is_none() {
                        return Err(format!("attribute type `{}` is not declared", spec.name));
                    }
                } else if self.index.get(&namespace, &name).next().is_none() {
                    return Err(format!(
                        "attribute type `{}` is not in the reference metadata",
                        spec.name
                    ));
                }
                Ok(metadata::Value::TypeName(metadata::TypeName {
                    namespace,
                    name,
                    generics: Vec::new(),
                }))
            }
            (metadata::Type::String, AttrArg::Str(value)) => {
                Ok(metadata::Value::Utf8(value.clone()))
            }
            // MIDL writes contract names unquoted: `[contract(MyContract, 1.0)]`.
            (metadata::Type::String, AttrArg::Path(value)) => Ok(metadata::Value::Utf8(
                value
                    .name
                    .rsplit('.')
                    .next()
                    .unwrap_or(&value.name)
                    .to_string(),
            )),
            (metadata::Type::ValueName(tn), AttrArg::Num(value)) => Ok(metadata::Value::EnumValue(
                tn.clone(),
                Box::new(metadata::Value::I32(*value as i32)),
            )),
            (metadata::Type::ValueName(tn), AttrArg::Path(spec)) => {
                let variant = spec
                    .name
                    .rsplit_once('.')
                    .map(|(_, variant)| variant)
                    .unwrap_or(&spec.name);
                let def = self
                    .index
                    .get(&tn.namespace, &tn.name)
                    .next()
                    .ok_or_else(|| {
                        format!(
                            "enum `{}.{}` is not in the reference metadata",
                            tn.namespace, tn.name
                        )
                    })?;
                let field = def
                    .fields()
                    .find(|field| {
                        field.name() == variant
                            && field.flags().contains(metadata::FieldAttributes::Literal)
                    })
                    .ok_or_else(|| {
                        format!(
                            "`{}` is not a variant of `{}.{}`",
                            variant, tn.namespace, tn.name
                        )
                    })?;
                let value = field
                    .constant()
                    .ok_or_else(|| "enum variant has no constant".to_string())?
                    .value();
                let value = match value {
                    metadata::Value::I32(value) => value,
                    metadata::Value::U32(value) => value as i32,
                    other => return Err(format!("unsupported enum variant value {other:?}")),
                };
                Ok(metadata::Value::EnumValue(
                    tn.clone(),
                    Box::new(metadata::Value::I32(value)),
                ))
            }
            (metadata::Type::I8, AttrArg::Num(value)) => Ok(metadata::Value::I8(*value as i8)),
            (metadata::Type::U8, AttrArg::Num(value)) => Ok(metadata::Value::U8(*value as u8)),
            (metadata::Type::I16, AttrArg::Num(value)) => Ok(metadata::Value::I16(*value as i16)),
            (metadata::Type::U16, AttrArg::Num(value)) => Ok(metadata::Value::U16(*value as u16)),
            (metadata::Type::I32, AttrArg::Num(value)) => Ok(metadata::Value::I32(*value as i32)),
            (metadata::Type::U32, AttrArg::Num(value)) => Ok(metadata::Value::U32(*value as u32)),
            // Contract versions are written as `major.minor`; metadata packs them as
            // `major << 16 | minor` (`[contract(..., 1.0)]` -> 0x0001_0000).
            (metadata::Type::U32, AttrArg::Float(value)) => {
                let major = value.trunc();
                let minor = (value.fract() * 10.0).round();
                if *value < 0.0 || !(0.0..=9.0).contains(&minor) {
                    return Err(format!("invalid contract version `{value}`"));
                }
                Ok(metadata::Value::U32(((major as u32) << 16) | minor as u32))
            }
            (metadata::Type::I64, AttrArg::Num(value)) => Ok(metadata::Value::I64(*value)),
            (metadata::Type::U64, AttrArg::Num(value)) => Ok(metadata::Value::U64(*value as u64)),
            (metadata::Type::F32, AttrArg::Float(value)) => Ok(metadata::Value::F32(*value as f32)),
            (metadata::Type::F64, AttrArg::Float(value)) => Ok(metadata::Value::F64(*value)),
            (metadata::Type::F64, AttrArg::Num(value)) => Ok(metadata::Value::F64(*value as f64)),
            (metadata::Type::Bool, AttrArg::Bool(value)) => Ok(metadata::Value::Bool(*value)),
            (metadata::Type::Bool, AttrArg::Num(value)) => Ok(metadata::Value::Bool(*value != 0)),
            _ => Err(format!(
                "unsupported attribute argument {arg:?} for type {ty:?}"
            )),
        }
    }

    // --- members ----------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn property(
        &mut self,
        name: &str,
        ty: &metadata::Type,
        get: bool,
        set: bool,
        noexcept: bool,
        flags: metadata::MethodAttributes,
        signature_flags: metadata::MethodCallAttributes,
    ) -> Result<writer::Property, String> {
        let mut getter = None;
        let mut setter = None;
        if get {
            let method = self.out.MethodDef(
                &format!("get_{name}"),
                &metadata::Signature {
                    flags: signature_flags,
                    return_type: ty.clone(),
                    types: vec![],
                },
                flags,
                method_impl_flags(flags),
            );
            if noexcept {
                self.attr(
                    writer::HasAttribute::MethodDef(method),
                    "NoException",
                    &[],
                    vec![],
                );
            }
            getter = Some(method);
        }
        if set {
            let method = self.out.MethodDef(
                &format!("put_{name}"),
                &metadata::Signature {
                    flags: signature_flags,
                    return_type: metadata::Type::Void,
                    types: vec![ty.clone()],
                },
                flags,
                method_impl_flags(flags),
            );
            if noexcept {
                self.attr(
                    writer::HasAttribute::MethodDef(method),
                    "NoException",
                    &[],
                    vec![],
                );
            }
            self.out.Param("value", 1, metadata::ParamAttributes::In);
            setter = Some(method);
        }
        let property = self.out.Property(name, ty);
        if let Some(getter) = getter {
            self.out.MethodSemantics(
                0x0002, // getter
                getter,
                writer::HasSemantics::Property(property),
            );
        }
        if let Some(setter) = setter {
            self.out.MethodSemantics(
                0x0001, // setter
                setter,
                writer::HasSemantics::Property(property),
            );
        }
        // `noexcept` describes the accessors: midlrt writes `NoExceptionAttribute` on both
        // the getter/setter methods and the property rows. windows-metadata has no Property
        // attribute parent, so the mirror writes the method rows, which is what bindgen and
        // the projections read.
        Ok(property)
    }

    fn event(
        &mut self,
        name: &str,
        handler: &metadata::Type,
        flags: metadata::MethodAttributes,
        signature_flags: metadata::MethodCallAttributes,
    ) -> Result<writer::Event, String> {
        let token = self.event_token();
        let add = self.out.MethodDef(
            &format!("add_{name}"),
            &metadata::Signature {
                flags: signature_flags,
                return_type: token.clone(),
                types: vec![handler.clone()],
            },
            flags,
            method_impl_flags(flags),
        );
        self.out.Param("handler", 1, metadata::ParamAttributes::In);
        let remove = self.out.MethodDef(
            &format!("remove_{name}"),
            &metadata::Signature {
                flags: signature_flags,
                return_type: metadata::Type::Void,
                types: vec![token.clone()],
            },
            flags,
            method_impl_flags(flags),
        );
        self.out.Param("token", 1, metadata::ParamAttributes::In);
        let event = self.out.Event(name, handler);
        self.out.MethodSemantics(
            0x0008, // add
            add,
            writer::HasSemantics::Event(event),
        );
        self.out.MethodSemantics(
            0x0010, // remove
            remove,
            writer::HasSemantics::Event(event),
        );
        // As with properties, the writer has no Event attribute parent.
        Ok(event)
    }

    fn method(
        &mut self,
        name: &str,
        ret: &TypeSpec,
        params: &[Param],
        flags: metadata::MethodAttributes,
        signature_flags: metadata::MethodCallAttributes,
        attrs: &[Attribute],
    ) -> Result<GuidMethod, String> {
        let name = name.to_string();
        let ret = self.resolve(ret)?;
        let types: Vec<metadata::Type> = params
            .iter()
            .map(|param| {
                if param.is_ref {
                    Err(format!(
                        "method `{name}` uses a `ref` parameter; WinRT metadata only supports `out`"
                    ))
                } else {
                    let ty = self.resolve(&param.ty)?;
                    if param.out && !matches!(ty, metadata::Type::Array(_)) {
                        Ok(metadata::Type::RefMut(Box::new(ty)))
                    } else {
                        Ok(ty)
                    }
                }
            })
            .collect::<Result<_, _>>()?;
        let out_flags: Vec<bool> = params.iter().map(|param| param.out).collect();
        let method = self.out.MethodDef(
            &name,
            &metadata::Signature {
                flags: signature_flags,
                return_type: ret.clone(),
                types: types.clone(),
            },
            flags,
            method_impl_flags(flags),
        );
        for (index, param) in params.iter().enumerate() {
            let mut param_flags = metadata::ParamAttributes::default();
            if param.out {
                param_flags |= metadata::ParamAttributes::Out;
            } else {
                param_flags |= metadata::ParamAttributes::In;
            }
            let param_row = self.out.Param(&param.name, (index + 1) as u16, param_flags);
            self.apply_attributes(writer::HasAttribute::Param(param_row), &param.attrs)?;
        }
        self.apply_attributes(writer::HasAttribute::MethodDef(method), attrs)?;
        Ok((name, types, out_flags, ret, false))
    }

    // --- declarations -----------------------------------------------------------

    fn delegate(&mut self, delegate: &Delegate) -> Result<(), String> {
        let base = self.out.TypeRef("System", "MulticastDelegate");
        let ty = self.out.TypeDef(
            self.namespace_name,
            &delegate.name,
            writer::TypeDefOrRef::TypeRef(base),
            metadata::TypeAttributes::Public
                | metadata::TypeAttributes::Sealed
                | metadata::TypeAttributes::WindowsRuntime,
        );
        let explicit_guid = explicit_guid(&delegate.attrs)?;
        self.attr_version(writer::HasAttribute::TypeDef(ty));
        self.apply_attributes(writer::HasAttribute::TypeDef(ty), &delegate.attrs)?;

        let ret = self.resolve(&delegate.ret)?;
        let params: Vec<metadata::Type> = delegate
            .params
            .iter()
            .map(|param| {
                if param.is_ref {
                    Err("delegate parameters cannot use `ref`".to_string())
                } else {
                    let ty = self.resolve(&param.ty)?;
                    if param.out && !matches!(ty, metadata::Type::Array(_)) {
                        Ok(metadata::Type::RefMut(Box::new(ty)))
                    } else {
                        Ok(ty)
                    }
                }
            })
            .collect::<Result<_, _>>()?;

        let out_flags: Vec<bool> = delegate.params.iter().map(|param| param.out).collect();
        let source_file = self.source_file(&delegate.name);
        match explicit_guid {
            Some((data1, data2, data3, data4)) => guid::emit(
                &mut self.out,
                writer::HasAttribute::TypeDef(ty),
                data1,
                data2,
                data3,
                data4,
            ),
            None => guid::derive_with_source(
                &mut self.out,
                writer::HasAttribute::TypeDef(ty),
                self.namespace_name,
                &delegate.name,
                &[(
                    "Invoke",
                    params.as_slice(),
                    out_flags.as_slice(),
                    &ret,
                    false,
                )],
                source_file.as_deref(),
            ),
        }

        self.out.MethodDef(
            ".ctor",
            &metadata::Signature {
                flags: metadata::MethodCallAttributes::HASTHIS,
                return_type: metadata::Type::Void,
                types: vec![metadata::Type::Object, metadata::Type::ISize],
            },
            metadata::MethodAttributes(0x1)
                | metadata::MethodAttributes::HideBySig
                | metadata::MethodAttributes::SpecialName
                | metadata::MethodAttributes::RTSpecialName,
            metadata::MethodImplAttributes::Runtime,
        );
        self.out
            .Param("object", 1, metadata::ParamAttributes::default());
        self.out
            .Param("method", 2, metadata::ParamAttributes::default());

        self.out.MethodDef(
            "Invoke",
            &metadata::Signature {
                flags: metadata::MethodCallAttributes::HASTHIS,
                return_type: ret,
                types: params,
            },
            metadata::MethodAttributes::Public
                | metadata::MethodAttributes::Virtual
                | metadata::MethodAttributes::HideBySig
                | metadata::MethodAttributes::NewSlot
                | metadata::MethodAttributes::SpecialName,
            metadata::MethodImplAttributes::Runtime,
        );
        for (index, param) in delegate.params.iter().enumerate() {
            let mut flags = metadata::ParamAttributes::default();
            if param.out {
                flags |= metadata::ParamAttributes::Out;
            } else {
                flags |= metadata::ParamAttributes::In;
            }
            let param_row = self.out.Param(&param.name, (index + 1) as u16, flags);
            self.apply_attributes(writer::HasAttribute::Param(param_row), &param.attrs)?;
        }
        Ok(())
    }

    fn enum_type(&mut self, value: &Enum) -> Result<(), String> {
        let base = self.out.TypeRef("System", "Enum");
        let ty = self.out.TypeDef(
            self.namespace_name,
            &value.name,
            writer::TypeDefOrRef::TypeRef(base),
            metadata::TypeAttributes::Public
                | metadata::TypeAttributes::Sealed
                | metadata::TypeAttributes::WindowsRuntime,
        );
        self.attr_version(writer::HasAttribute::TypeDef(ty));
        self.apply_attributes(writer::HasAttribute::TypeDef(ty), &value.attrs)?;

        self.out.Field(
            "value__",
            &metadata::Type::I32,
            metadata::FieldAttributes(0x1)
                | metadata::FieldAttributes::SpecialName
                | metadata::FieldAttributes::RTSpecialName,
        );

        let mut values = Vec::new();
        flatten_enum_values(&value.values, &mut values);
        let enum_type = metadata::Type::ValueName(self.type_name(&value.name));
        let mut next = 0i64;
        for value in values {
            let literal = value.value.unwrap_or(next);
            next = literal.wrapping_add(1);
            let literal = i32::try_from(literal)
                .map_err(|_| format!("enum value `{}` does not fit in an Int32", value.name))?;
            let field = self.out.Field(
                &value.name,
                &enum_type,
                metadata::FieldAttributes::Public
                    | metadata::FieldAttributes::Static
                    | metadata::FieldAttributes::Literal
                    | metadata::FieldAttributes::HasDefault,
            );
            self.out.Constant(
                writer::HasConstant::Field(field),
                &metadata::Value::I32(literal),
            );
            self.apply_attributes(writer::HasAttribute::Field(field), &value.attrs)?;
        }
        Ok(())
    }

    fn struct_type(&mut self, value: &Struct) -> Result<(), String> {
        let base = self.out.TypeRef("System", "ValueType");
        let ty = self.out.TypeDef(
            self.namespace_name,
            &value.name,
            writer::TypeDefOrRef::TypeRef(base),
            metadata::TypeAttributes::Public
                | metadata::TypeAttributes::Sealed
                | metadata::TypeAttributes::SequentialLayout
                | metadata::TypeAttributes::WindowsRuntime,
        );
        self.attr_version(writer::HasAttribute::TypeDef(ty));
        self.apply_attributes(writer::HasAttribute::TypeDef(ty), &value.attrs)?;

        for field in &value.fields {
            if field.is_static {
                return Err(format!(
                    "struct `{}` has a static field; WinRT structs only support instance fields",
                    value.name
                ));
            }
            let field_ty = self.resolve(&field.ty)?;
            let row = self
                .out
                .Field(&field.name, &field_ty, metadata::FieldAttributes::Public);
            self.apply_attributes(writer::HasAttribute::Field(row), &field.attrs)?;
        }
        Ok(())
    }

    fn declared_interface(&mut self, interface: &Interface) -> Result<(), String> {
        let mut flags = metadata::TypeAttributes::Interface
            | metadata::TypeAttributes::Abstract
            | metadata::TypeAttributes::WindowsRuntime;
        let exclusive = interface
            .attrs
            .iter()
            .any(|attr| attribute_base_name(&attr.name).eq_ignore_ascii_case("exclusiveto"));
        if !exclusive {
            flags |= metadata::TypeAttributes::Public;
        }
        let ty = self.out.TypeDef(
            self.namespace_name,
            &interface.name,
            writer::TypeDefOrRef::default(),
            flags,
        );
        let target = writer::HasAttribute::TypeDef(ty);
        let explicit_guid = explicit_guid(&interface.attrs)?;
        self.attr_version(target);
        self.apply_attributes(target, &interface.attrs)?;

        for extends in &interface.extends {
            let (name, category) = self.resolve_category(&extends.ty)?;
            if category != TypeCategory::Interface {
                return Err(format!(
                    "interface `{}` extends `{}`, which is not an interface",
                    interface.name, extends.ty.name
                ));
            }
            // Every WinRT interface implicitly derives from `IInspectable`; metadata
            // records only explicit WinRT interface inheritance.
            if name.namespace == "Windows.Foundation" && name.name == "IInspectable" {
                continue;
            }
            self.out.InterfaceImpl(ty, &metadata::Type::ClassName(name));
        }
        // `requires` is a semantic declaration that implementers must also implement the
        // required interface; it is not metadata inheritance, so it emits no row. It is
        // still validated here.
        for requires in &interface.requires {
            let (_, category) = self.resolve_category(&requires.ty)?;
            if category != TypeCategory::Interface {
                return Err(format!(
                    "interface `{}` requires `{}`, which is not an interface",
                    interface.name, requires.ty.name
                ));
            }
        }

        let members: Vec<&Member> = interface.members.iter().collect();
        let mut methods = Vec::new();
        self.interface_members(ty, &members, false, &mut methods)?;
        let refs: Vec<(&str, &[metadata::Type], &[bool], &metadata::Type, bool)> = methods
            .iter()
            .map(|(name, types, outs, ret, event_remove)| {
                (
                    name.as_str(),
                    types.as_slice(),
                    outs.as_slice(),
                    ret,
                    *event_remove,
                )
            })
            .collect();
        let source_file = self.source_file(&interface.name);
        match explicit_guid {
            Some((data1, data2, data3, data4)) => {
                guid::emit(&mut self.out, target, data1, data2, data3, data4)
            }
            None => guid::derive_with_source(
                &mut self.out,
                target,
                self.namespace_name,
                &interface.name,
                &refs,
                source_file.as_deref(),
            ),
        }
        Ok(())
    }

    fn class(&mut self, class: &Class) -> Result<(), String> {
        let default_interface_attr =
            named_interface(&class.attrs, "interface_name", self.namespace_name)?;
        let statics_interface_attr =
            named_interface(&class.attrs, "static_name", self.namespace_name)?;
        let factory_interface_attr =
            named_interface(&class.attrs, "constructor_name", self.namespace_name)?;

        let mut collected = CollectedMembers::default();
        collect_members(&class.members, self.namespace_name, &mut collected)?;
        let members = collected.all;
        let instance_members = collected.instance;
        let has_default_statics = !collected.statics.is_empty() || statics_interface_attr.is_some();
        let has_default_interface_attr = class
            .attrs
            .iter()
            .any(|attr| attribute_base_name(&attr.name).eq_ignore_ascii_case("default_interface"));

        let public_ctors: Vec<&Ctor> = class.ctors.iter().filter(|ctor| !ctor.protected).collect();
        let default_ctor = public_ctors.iter().any(|ctor| ctor.params.is_empty());
        let parameterized: Vec<&Ctor> = public_ctors
            .iter()
            .cloned()
            .filter(|ctor| !ctor.params.is_empty())
            .collect();
        // MIDL exposes constructors of unsealed runtimeclasses through a
        // composable factory instead of an activatable one, so derived classes
        // can provide the base interface.
        let composable = !class.is_static && class.unsealed && !public_ctors.is_empty();
        let has_factory = !parameterized.is_empty() || composable;
        if factory_interface_attr.is_some() && !has_factory {
            return Err(format!(
                "`constructor_name` on runtimeclass `{}` requires at least one public parameterized constructor (protected/composable constructors are not supported yet)",
                class.name
            ));
        }

        if class.is_static {
            if class.unsealed {
                return Err(format!(
                    "static runtimeclass `{}` cannot be unsealed",
                    class.name
                ));
            }
            if !class.ctors.is_empty() {
                return Err(format!(
                    "static runtimeclass `{}` cannot declare constructors",
                    class.name
                ));
            }
            if !class.extends.is_empty() {
                return Err(format!(
                    "static runtimeclass `{}` cannot extend a class or implement interfaces",
                    class.name
                ));
            }
            if !instance_members.is_empty() || !collected.instance_groups.is_empty() {
                return Err(format!(
                    "static runtimeclass `{}` can only declare static members",
                    class.name
                ));
            }
            if default_interface_attr.is_some() {
                return Err(format!(
                    "static runtimeclass `{}` cannot declare `interface_name`",
                    class.name
                ));
            }
        }

        // A runtimeclass whose declared "base" is an interface uses that interface as its
        // default interface instead of the synthesized `I{Class}` (MIDL3's
        // `runtimeclass X : ISomething`). Everything else derives from a class.
        let mut base_class = None;
        let mut interfaces = Vec::new();
        let mut explicit_default = None;
        for extends in &class.extends {
            let (name, category) = self.resolve_category(&extends.ty)?;
            match category {
                TypeCategory::Interface => {
                    if extends
                        .attrs
                        .iter()
                        .any(|attr| attribute_base_name(&attr.name).eq_ignore_ascii_case("default"))
                    {
                        explicit_default = Some(name);
                    } else {
                        interfaces.push(name);
                    }
                }
                TypeCategory::Class => {
                    if base_class.is_some() {
                        return Err(format!(
                            "runtimeclass `{}` has more than one base class",
                            class.name
                        ));
                    }
                    base_class = Some(name);
                }
                _ => {
                    return Err(format!(
                        "runtimeclass `{}` extends `{}`, which is not a class or interface",
                        class.name, extends.ty.name
                    ))
                }
            }
        }
        let external_default = explicit_default;
        if external_default.is_some() && default_interface_attr.is_some() {
            return Err(format!(
                "runtimeclass `{}` uses an external default interface and cannot also specify `interface_name`",
                class.name
            ));
        }

        // MIDL lists the transitive bases of generic collection interfaces on
        // the runtimeclass (IObservableVector<T> also implements IVector<T> and
        // IIterable<T>).  Projections such as CsWinRT rely on those rows.
        let mut interface_closure = Vec::new();
        let mut interface_seen = std::collections::HashSet::new();
        for name in &interfaces {
            expand_interface(name, &mut interface_closure, &mut interface_seen);
        }
        let mut default_bases = Vec::new();
        if let Some(default) = &external_default {
            let mut seen = std::collections::HashSet::new();
            for base in interface_bases(default) {
                expand_interface(&base, &mut default_bases, &mut seen);
            }
        }

        let default_interface = match default_interface_attr {
            Some(spec) => spec,
            None => {
                // MIDL names the generated default interface `I{Class}` and
                // appends the first free ordinal when a declared interface
                // already uses that name (`ITrigger` next to `class Trigger`).
                let mut suffix = 1u32;
                loop {
                    let name = if suffix == 1 {
                        format!("I{}", class.name)
                    } else {
                        format!("I{}{}", class.name, suffix)
                    };
                    if self.local_category_in(self.namespace_name, &name).is_none() {
                        break GeneratedInterface::local(self.namespace_name, name);
                    }
                    suffix += 1;
                }
            }
        };
        // MIDL puts instance members declared alongside an external default
        // interface into a separate, synthesized interface named after the
        // class.  If that name is already taken (`IActivity` next to
        // `runtimeclass Activity`, for example), append the first free ordinal.
        let secondary_interface = if external_default.is_some() && !instance_members.is_empty() {
            let mut suffix = 1u32;
            loop {
                let name = if suffix == 1 {
                    format!("I{}", class.name)
                } else {
                    format!("I{}{}", class.name, suffix)
                };
                if self.local_category_in(self.namespace_name, &name).is_none() {
                    break Some(GeneratedInterface::local(self.namespace_name, name));
                }
                suffix += 1;
            }
        } else {
            None
        };
        let statics_interface = statics_interface_attr.unwrap_or_else(|| {
            GeneratedInterface::local(self.namespace_name, format!("I{}Statics", class.name))
        });
        let factory_interface = factory_interface_attr.unwrap_or_else(|| {
            GeneratedInterface::local(self.namespace_name, format!("I{}Factory", class.name))
        });

        let overridable_members = collected.overridable.clone();
        let overrides_interface =
            GeneratedInterface::local(self.namespace_name, format!("I{}Overrides", class.name));
        if !class.is_static && !overridable_members.is_empty() {
            self.interface(class, &overrides_interface, false, &overridable_members)?;
        }
        let protected_members = collected.protected.clone();
        let protected_interface = if !class.is_static && !protected_members.is_empty() {
            let mut suffix = 1u32;
            loop {
                let name = if suffix == 1 {
                    format!("I{}Protected", class.name)
                } else {
                    format!("I{}Protected{}", class.name, suffix)
                };
                if self.local_category_in(self.namespace_name, &name).is_none() {
                    break Some(GeneratedInterface::local(self.namespace_name, name));
                }
                suffix += 1;
            }
        } else {
            None
        };
        if let Some(interface) = &protected_interface {
            self.interface(class, interface, false, &protected_members)?;
        }
        if !class.is_static && external_default.is_none() {
            if !instance_members.is_empty()
                || !class.ctors.is_empty()
                || default_interface.guid.is_some()
                || has_default_interface_attr
            {
                self.interface(class, &default_interface, false, &instance_members)?;
            }
        }
        if let Some(interface) = &secondary_interface {
            self.interface(class, interface, false, &instance_members)?;
        }
        for (spec, group) in &collected.instance_groups {
            self.interface(class, spec, false, group)?;
        }
        if has_default_statics {
            self.interface(class, &statics_interface, true, &collected.statics)?;
        }
        for (spec, group) in &collected.static_groups {
            self.interface(class, spec, true, group)?;
        }
        if has_factory {
            let ctors: &[&Ctor] = if composable {
                &public_ctors
            } else {
                &parameterized
            };
            self.factory_interface(class, &factory_interface, ctors, composable)?;
        }

        // The runtimeclass itself. A class with an external default interface still
        // derives from `System.Object`; the interface is recorded below.
        let base = match &base_class {
            Some(name) => {
                writer::TypeDefOrRef::TypeRef(self.out.TypeRef(&name.namespace, &name.name))
            }
            None => writer::TypeDefOrRef::TypeRef(self.out.TypeRef("System", "Object")),
        };
        let mut flags = metadata::TypeAttributes::Public | metadata::TypeAttributes::WindowsRuntime;
        if class.is_static {
            // A static runtimeclass is a sealed, abstract statics container.
            flags |= metadata::TypeAttributes::Abstract;
        }
        if class.is_static || !class.unsealed {
            flags |= metadata::TypeAttributes::Sealed;
        }
        let ty = self
            .out
            .TypeDef(self.namespace_name, &class.name, base, flags);

        // Public constructors as class-level `.ctor` rows, exactly as midlrt writes them.
        // The C++/WinRT XAML compiler's markup-construction check looks for a public
        // parameterless `.ctor` on the runtimeclass; an `Activatable` attribute alone is
        // not enough (`WMC0100 ... must have a public default constructor`).
        for ctor in &class.ctors {
            if ctor.params.iter().any(|param| param.out || param.is_ref) {
                return Err(format!(
                    "constructor `{}.{}(…)` uses an `out`/`ref` parameter, which WinRT constructors cannot expose",
                    self.namespace_name, class.name
                ));
            }
            let types: Vec<metadata::Type> = ctor
                .params
                .iter()
                .map(|param| self.resolve(&param.ty))
                .collect::<Result<_, _>>()?;
            let mut ctor_flags = metadata::MethodAttributes::HideBySig
                | metadata::MethodAttributes::SpecialName
                | metadata::MethodAttributes::RTSpecialName;
            if ctor.protected {
                // MethodAttributes does not expose `Family`.
                ctor_flags |= metadata::MethodAttributes(0x4);
            } else {
                ctor_flags |= metadata::MethodAttributes::Public;
            }
            let method = self.out.MethodDef(
                ".ctor",
                &metadata::Signature {
                    flags: metadata::MethodCallAttributes::HASTHIS,
                    return_type: metadata::Type::Void,
                    types,
                },
                ctor_flags,
                method_impl_flags(ctor_flags),
            );
            for (index, param) in ctor.params.iter().enumerate() {
                let flags = if param.out {
                    metadata::ParamAttributes::Out
                } else {
                    metadata::ParamAttributes::In
                };
                let row = self.out.Param(&param.name, (index + 1) as u16, flags);
                self.apply_attributes(writer::HasAttribute::Param(row), &param.attrs)?;
            }
            self.apply_attributes(writer::HasAttribute::MethodDef(method), &ctor.attrs)?;
        }

        let target = writer::HasAttribute::TypeDef(ty);
        self.attr_version(target);
        if class.is_static
            || !class.ctors.is_empty()
            || has_default_statics
            || !collected.static_groups.is_empty()
        {
            self.attr_threading(target);
        }
        self.attr_marshaling(target);
        if default_ctor && !composable {
            self.attr_activatable(target);
        }
        if has_factory {
            if composable {
                self.attr_composable(target, &factory_interface.type_name());
            } else {
                self.attr_activatable_factory(target, &factory_interface.type_name());
            }
        }
        if has_default_statics {
            self.attr_statics(target, &statics_interface.type_name());
        }
        for (spec, _) in &collected.static_groups {
            self.attr_statics(target, &spec.type_name());
        }
        self.apply_attributes(target, &class.attrs)?;

        if !class.is_static {
            // The synthesized interface for instance members comes first, as
            // MIDL emits it before the explicit default interface.
            if let Some(interface) = &secondary_interface {
                self.out
                    .InterfaceImpl(ty, &metadata::Type::ClassName(interface.type_name()));
            }
            // Default interface: `InterfaceImpl` plus the `Default` attribute.
            if external_default.is_some()
                || !instance_members.is_empty()
                || !class.ctors.is_empty()
                || default_interface.guid.is_some()
                || has_default_interface_attr
            {
                let default_type = match &external_default {
                    Some(name) => metadata::Type::ClassName(name.clone()),
                    None => metadata::Type::ClassName(default_interface.type_name()),
                };
                let interface_impl = self.out.InterfaceImpl(ty, &default_type);
                self.attr(
                    writer::HasAttribute::InterfaceImpl(interface_impl),
                    "Default",
                    &[],
                    vec![],
                );
            }
            // Bases inherited by an external default interface.
            for name in &default_bases {
                self.out
                    .InterfaceImpl(ty, &metadata::Type::ClassName(name.clone()));
            }
            // Additional interfaces are implemented without the `Default` attribute.
            for name in &interface_closure {
                self.out
                    .InterfaceImpl(ty, &metadata::Type::ClassName(name.clone()));
            }
            for (spec, _) in &collected.instance_groups {
                self.out
                    .InterfaceImpl(ty, &metadata::Type::ClassName(spec.type_name()));
            }
            if let Some(interface) = &protected_interface {
                let row = self
                    .out
                    .InterfaceImpl(ty, &metadata::Type::ClassName(interface.type_name()));
                self.apply_attribute(
                    writer::HasAttribute::InterfaceImpl(row),
                    &Attribute {
                        name: "protected".to_string(),
                        positional: Vec::new(),
                        named: Vec::new(),
                    },
                )?;
            }
            if !overridable_members.is_empty() {
                let row = self.out.InterfaceImpl(
                    ty,
                    &metadata::Type::ClassName(overrides_interface.type_name()),
                );
                self.apply_attribute(
                    writer::HasAttribute::InterfaceImpl(row),
                    &Attribute {
                        name: "overridable".to_string(),
                        positional: Vec::new(),
                        named: Vec::new(),
                    },
                )?;
            }
        }

        let mut first_property = None;
        let mut first_event = None;
        self.emit_ast_class_members(class, &members, &mut first_property, &mut first_event)?;
        self.emit_implemented_interface_members(
            class,
            &external_default,
            &default_bases,
            &interface_closure,
            &mut first_property,
            &mut first_event,
        )?;
        if let Some(property) = first_property {
            self.out.PropertyMap(ty, property);
        }
        if let Some(event) = first_event {
            self.out.EventMap(ty, event);
        }
        Ok(())
    }

    fn emit_ast_class_members(
        &mut self,
        class: &Class,
        members: &[&Member],
        first_property: &mut Option<writer::Property>,
        first_event: &mut Option<writer::Event>,
    ) -> Result<(), String> {
        for member in members {
            if let Member::Property {
                attrs,
                name,
                ty: member_ty,
                get,
                set,
                is_static: false,
                protected,
                overridable,
                ..
            } = member
            {
                let member_ty = self.resolve(member_ty)?;
                let flags = if *overridable {
                    // Overridable members are protected virtual on the class:
                    // MIDLRT marks them Family (not Public/Final).  XamlCompiler
                    // reflects only public members, so exposing them as public
                    // makes it call a member the projection does not expose.
                    instance_overridable_property_flags()
                } else if *protected {
                    instance_protected_property_flags()
                } else {
                    class_member_flags()
                };
                let property = self.property(
                    name,
                    &member_ty,
                    *get,
                    *set,
                    is_noexcept(attrs),
                    flags,
                    metadata::MethodCallAttributes::HASTHIS,
                )?;
                first_property.get_or_insert(property);
            }
        }
        for member in members {
            if let Member::Property {
                attrs,
                name,
                ty: member_ty,
                get,
                set,
                is_static: true,
                protected,
                ..
            } = member
            {
                if *protected {
                    return Err(format!(
                        "static property `{name}` on runtimeclass `{}` cannot be protected",
                        class.name
                    ));
                }
                let member_ty = self.resolve(member_ty)?;
                let property = self.property(
                    name,
                    &member_ty,
                    *get,
                    *set,
                    is_noexcept(attrs),
                    static_member_flags(),
                    metadata::MethodCallAttributes::default(),
                )?;
                first_property.get_or_insert(property);
            }
        }
        let mut method_totals: HashMap<String, u32> = HashMap::new();
        for member in members {
            if let Member::Method { name, .. } = member {
                *method_totals.entry(name.clone()).or_insert(0) += 1;
            }
        }
        let mut used_method_names: HashMap<String, u32> = HashMap::new();
        for member in members {
            match member {
                Member::Method {
                    attrs,
                    name,
                    ret,
                    params,
                    is_static,
                    protected,
                    overridable,
                    ..
                } => {
                    if (*protected || *overridable) && *is_static {
                        return Err(format!(
                            "static method `{name}` on runtimeclass `{}` cannot be protected",
                            class.name
                        ));
                    }
                    let flags = if *is_static {
                        class_method_flags()
                    } else if *overridable {
                        instance_overridable_method_flags()
                    } else if *protected {
                        instance_protected_method_flags()
                    } else {
                        instance_method_flags()
                    };
                    let signature_flags = if *is_static {
                        metadata::MethodCallAttributes::default()
                    } else {
                        metadata::MethodCallAttributes::HASTHIS
                    };
                    let count = used_method_names.entry(name.clone()).or_insert(0);
                    *count += 1;
                    let overloaded = method_totals.get(name).copied().unwrap_or(0) > 1;
                    let mut method_attrs = attrs.clone();
                    if let Some(abi_name) = method_name_value(attrs) {
                        // `[method_name]` sets the ABI name while the class keeps
                        // the name written in the IDL.
                        method_attrs.push(overload_attribute(&abi_name));
                    } else if overloaded {
                        let abi_name = if *count == 1 {
                            name.clone()
                        } else {
                            format!("{name}{count}")
                        };
                        method_attrs.push(overload_attribute(&abi_name));
                    }
                    self.method(name, ret, params, flags, signature_flags, &method_attrs)?;
                }
                Member::Event {
                    attrs: _,
                    name,
                    ty: handler_ty,
                    is_static,
                    ..
                } => {
                    let handler_ty = self.resolve(handler_ty)?;
                    let flags = if *is_static {
                        static_member_flags()
                    } else {
                        class_member_flags()
                    };
                    let signature_flags = if *is_static {
                        metadata::MethodCallAttributes::default()
                    } else {
                        metadata::MethodCallAttributes::HASTHIS
                    };
                    let event = self.event(name, &handler_ty, flags, signature_flags)?;
                    first_event.get_or_insert(event);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn emit_implemented_interface_members(
        &mut self,
        class: &Class,
        external_default: &Option<metadata::TypeName>,
        default_bases: &[metadata::TypeName],
        interface_closure: &[metadata::TypeName],
        first_property: &mut Option<writer::Property>,
        first_event: &mut Option<writer::Event>,
    ) -> Result<(), String> {
        let mut interfaces = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut add = |name: &metadata::TypeName| {
            let key = format!("{}.{}{:?}", name.namespace, name.name, name.generics);
            if seen.insert(key) {
                interfaces.push(name.clone());
            }
        };
        if let Some(name) = external_default {
            add(name);
        }
        for name in default_bases {
            add(name);
        }
        for name in interface_closure {
            add(name);
        }

        let mut local_interfaces = Vec::new();
        let mut external_interfaces = Vec::new();
        for name in &interfaces {
            if name.namespace == self.namespace_name {
                if let Some(interface) = self
                    .namespace
                    .interfaces
                    .iter()
                    .find(|interface| interface.name == name.name)
                {
                    local_interfaces.push(interface.clone());
                    continue;
                }
            }
            external_interfaces.push(self.capture_external_interface(name)?);
        }

        for interface in &local_interfaces {
            let members: Vec<&Member> = interface.members.iter().collect();
            self.emit_ast_class_members(class, &members, first_property, first_event)?;
        }
        for interface in &external_interfaces {
            self.emit_external_interface_members(interface, first_property, first_event)?;
        }
        Ok(())
    }

    fn capture_external_interface(
        &self,
        name: &metadata::TypeName,
    ) -> Result<ExternalInterface, String> {
        let def = self
            .index
            .get(&name.namespace, metadata::trim_tick(&name.name))
            .next()
            .ok_or_else(|| {
                format!(
                    "interface `{}.{}` is not in the reference metadata",
                    name.namespace, name.name
                )
            })?;
        let generics = name.generics.clone();
        let mut result = ExternalInterface::default();
        for property in def.properties() {
            result.properties.push(RefProperty {
                name: property.name().to_string(),
                ty: property.ty(&generics),
                getter: property.getter().map(|method| method.name().to_string()),
                setter: property.setter().map(|method| method.name().to_string()),
            });
        }
        for event in def.events() {
            result.events.push(RefEvent {
                name: event.name().to_string(),
                ty: event.ty(&generics),
                adder: event.adder().map(|method| method.name().to_string()),
                remover: event.remover().map(|method| method.name().to_string()),
            });
        }
        for method in def.methods() {
            let signature = method.signature(&generics);
            let params = method
                .params_by_sequence(signature.types.len())
                .ok()
                .map(|map| {
                    (0..signature.types.len())
                        .map(|index| {
                            let param = map.params().get(index).and_then(|param| *param);
                            let (name, flags) = match param {
                                Some(param) => (param.name().to_string(), param.flags()),
                                None => (String::new(), metadata::ParamAttributes::default()),
                            };
                            RefParam { name, flags }
                        })
                        .collect()
                })
                .unwrap_or_default();
            result.methods.push(RefMethod {
                name: method.name().to_string(),
                signature,
                flags: method.flags(),
                attrs: ref_attributes(&method),
                params,
            });
        }
        Ok(result)
    }

    fn emit_external_interface_members(
        &mut self,
        interface: &ExternalInterface,
        first_property: &mut Option<writer::Property>,
        first_event: &mut Option<writer::Event>,
    ) -> Result<(), String> {
        let mut methods = HashMap::new();
        for method in &interface.methods {
            let flags = if method
                .flags
                .contains(metadata::MethodAttributes::SpecialName)
            {
                class_member_flags()
            } else {
                instance_method_flags()
            };
            let row = self.out.MethodDef(
                &method.name,
                &method.signature,
                flags,
                metadata::MethodImplAttributes::Runtime,
            );
            for (index, param) in method.params.iter().enumerate() {
                self.out.Param(&param.name, (index + 1) as u16, param.flags);
            }
            self.copy_ref_attributes(writer::HasAttribute::MethodDef(row), &method.attrs);
            methods.insert(method.name.clone(), row);
        }
        for property in &interface.properties {
            let row = self.out.Property(&property.name, &property.ty);
            first_property.get_or_insert(row);
            if let Some(name) = &property.getter {
                if let Some(&method) = methods.get(name) {
                    self.out
                        .MethodSemantics(0x0002, method, writer::HasSemantics::Property(row));
                }
            }
            if let Some(name) = &property.setter {
                if let Some(&method) = methods.get(name) {
                    self.out
                        .MethodSemantics(0x0001, method, writer::HasSemantics::Property(row));
                }
            }
        }
        for event in &interface.events {
            let row = self.out.Event(&event.name, &event.ty);
            first_event.get_or_insert(row);
            if let Some(name) = &event.adder {
                if let Some(&method) = methods.get(name) {
                    self.out
                        .MethodSemantics(0x0008, method, writer::HasSemantics::Event(row));
                }
            }
            if let Some(name) = &event.remover {
                if let Some(&method) = methods.get(name) {
                    self.out
                        .MethodSemantics(0x0010, method, writer::HasSemantics::Event(row));
                }
            }
        }
        Ok(())
    }

    fn copy_ref_attributes(&mut self, target: writer::HasAttribute, attrs: &[RefAttribute]) {
        for attr in attrs {
            let typeref = self.out.TypeRef(&attr.namespace, &attr.name);
            let ctor = self.out.MemberRef(
                ".ctor",
                &attr.signature,
                writer::MemberRefParent::TypeRef(typeref),
            );
            self.out
                .Attribute(target, writer::AttributeType::MemberRef(ctor), &attr.values);
        }
    }

    fn interface(
        &mut self,
        class: &Class,
        spec: &GeneratedInterface,
        statics: bool,
        members: &[&Member],
    ) -> Result<(), String> {
        // Interfaces have no base type (`Extends` is nil); a `System.Object` base would
        // make metadata readers classify them as classes.
        let type_name = spec.type_name();
        let ty = self.interface_type_named(&type_name);
        let target = writer::HasAttribute::TypeDef(ty);
        self.attr_version(target);
        self.attr_exclusive_to(target, &class.name);
        if has_webhosthidden(&class.attrs) {
            self.attr(target, "WebHostHidden", &[], vec![]);
        }

        let selected: Vec<&Member> = members
            .iter()
            .cloned()
            .filter(|member| is_static(member) == statics)
            .collect();
        let mut methods = Vec::new();
        self.interface_members(ty, &selected, statics, &mut methods)?;
        let refs: Vec<(&str, &[metadata::Type], &[bool], &metadata::Type, bool)> = methods
            .iter()
            .map(|(name, types, outs, ret, event_remove)| {
                (
                    name.as_str(),
                    types.as_slice(),
                    outs.as_slice(),
                    ret,
                    *event_remove,
                )
            })
            .collect();
        let source_file = self.source_file(&class.name);
        match spec.guid {
            Some((data1, data2, data3, data4)) => {
                guid::emit(&mut self.out, target, data1, data2, data3, data4)
            }
            None => guid::derive_with_source(
                &mut self.out,
                target,
                &spec.namespace,
                &spec.name,
                &refs,
                source_file.as_deref(),
            ),
        }
        Ok(())
    }

    fn interface_members(
        &mut self,
        ty: writer::TypeDef,
        members: &[&Member],
        statics: bool,
        methods: &mut Vec<GuidMethod>,
    ) -> Result<(), String> {
        let mut first_property = None;
        let mut first_event = None;
        let mut method_totals: HashMap<String, u32> = HashMap::new();
        for member in members {
            if let Member::Method { name, .. } = member {
                *method_totals.entry(name.clone()).or_insert(0) += 1;
            }
        }
        let mut used_method_names: HashMap<String, u32> = HashMap::new();
        for member in members {
            match member {
                Member::Property {
                    attrs,
                    name,
                    ty: member_ty,
                    get,
                    set,
                    is_static,
                    protected,
                    ..
                } => {
                    if *is_static && !statics {
                        return Err(format!(
                            "interface member `{name}` is static; add it to a runtimeclass statics interface instead"
                        ));
                    }
                    if *protected && *is_static {
                        return Err(format!("static property `{name}` cannot be protected"));
                    }
                    let member_ty = self.resolve(member_ty)?;
                    let flags = interface_member_flags();
                    let property = self.property(
                        name,
                        &member_ty,
                        *get,
                        *set,
                        is_noexcept(attrs),
                        flags,
                        metadata::MethodCallAttributes::HASTHIS,
                    )?;
                    first_property.get_or_insert(property);
                    if *get {
                        methods.push((
                            format!("get_{name}"),
                            vec![],
                            vec![],
                            member_ty.clone(),
                            false,
                        ));
                    }
                    if *set {
                        methods.push((
                            format!("put_{name}"),
                            vec![member_ty.clone()],
                            vec![false],
                            metadata::Type::Void,
                            false,
                        ));
                    }
                }
                Member::Method {
                    attrs,
                    name,
                    ret,
                    params,
                    is_static,
                    protected,
                    ..
                } => {
                    if *is_static && !statics {
                        return Err(format!(
                            "interface member `{name}` is static; add it to a runtimeclass statics interface instead"
                        ));
                    }
                    if *protected && statics {
                        return Err(format!("static method `{name}` cannot be protected"));
                    }
                    let flags = interface_method_flags();
                    let count = used_method_names.entry(name.clone()).or_insert(0);
                    *count += 1;
                    let overloaded = method_totals.get(name).copied().unwrap_or(0) > 1;
                    let mut method_attrs = attrs.clone();
                    let abi_name = if let Some(abi_name) = method_name_value(attrs) {
                        method_attrs.push(overload_attribute(&abi_name));
                        abi_name
                    } else if overloaded {
                        let abi_name = if *count == 1 {
                            name.clone()
                        } else {
                            format!("{name}{count}")
                        };
                        method_attrs.push(overload_attribute(&abi_name));
                        abi_name
                    } else {
                        name.clone()
                    };
                    let mut method = self.method(
                        name,
                        ret,
                        params,
                        flags,
                        metadata::MethodCallAttributes::HASTHIS,
                        &method_attrs,
                    )?;
                    method.0 = abi_name;
                    methods.push(method);
                }
                Member::Event {
                    attrs: _,
                    name,
                    ty: handler_ty,
                    is_static,
                    ..
                } => {
                    if *is_static && !statics {
                        return Err(format!(
                            "interface member `{name}` is a static event; add it to a runtimeclass statics interface instead"
                        ));
                    }
                    let handler_ty = self.resolve(handler_ty)?;
                    let event = self.event(
                        name,
                        &handler_ty,
                        interface_member_flags(),
                        metadata::MethodCallAttributes::HASTHIS,
                    )?;
                    first_event.get_or_insert(event);
                    methods.push((
                        format!("add_{name}"),
                        vec![handler_ty.clone()],
                        vec![false],
                        self.event_token(),
                        false,
                    ));
                    methods.push((
                        format!("remove_{name}"),
                        vec![self.event_token()],
                        vec![false],
                        metadata::Type::Void,
                        true,
                    ));
                }
                Member::Scope { .. } => unreachable!("scopes are flattened before emission"),
            }
        }
        if let Some(property) = first_property {
            self.out.PropertyMap(ty, property);
        }
        if let Some(event) = first_event {
            self.out.EventMap(ty, event);
        }
        Ok(())
    }

    fn interface_type_named(&mut self, name: &metadata::TypeName) -> writer::TypeDef {
        self.out.TypeDef(
            &name.namespace,
            &name.name,
            writer::TypeDefOrRef::default(),
            metadata::TypeAttributes::Interface
                | metadata::TypeAttributes::Abstract
                | metadata::TypeAttributes::WindowsRuntime,
        )
    }

    fn factory_interface(
        &mut self,
        class: &Class,
        spec: &GeneratedInterface,
        ctors: &[&Ctor],
        composable: bool,
    ) -> Result<(), String> {
        // Interfaces have no base type (`Extends` is nil); a `System.Object` base would
        // make metadata readers classify them as classes.
        let spec_name = spec.type_name();
        let ty = self.interface_type_named(&spec_name);
        let target = writer::HasAttribute::TypeDef(ty);
        self.attr_version(target);
        self.attr_exclusive_to(target, &class.name);
        if has_webhosthidden(&class.attrs) {
            self.attr(target, "WebHostHidden", &[], vec![]);
        }

        let returns = metadata::Type::ClassName(self.type_name(&class.name));
        let mut methods = Vec::new();
        for (ctor_index, ctor) in ctors.iter().enumerate() {
            let method_name = if ctor_index == 0 {
                "CreateInstance".to_string()
            } else {
                format!("CreateInstance{}", ctor_index + 1)
            };
            // MIDL lists the return `value` parameter first (sequence 0), then the
            // constructor parameters, then the composable base/inner pair.
            let mut param_types: Vec<metadata::Type> = Vec::new();
            let mut param_names: Vec<String> = vec!["value".to_string()];
            let mut out_flags: Vec<bool> = vec![false];
            let mut attr_params: Vec<Option<&[Attribute]>> = vec![None];
            for param in &ctor.params {
                if param.is_ref || param.out {
                    return Err("factory constructor parameters cannot use `out`/`ref`".to_string());
                }
                param_types.push(self.resolve(&param.ty)?);
                param_names.push(param.name.clone());
                out_flags.push(false);
                attr_params.push(Some(&param.attrs));
            }
            if composable {
                param_types.push(metadata::Type::Object);
                param_names.push("baseInterface".to_string());
                out_flags.push(false);
                attr_params.push(None);
                param_types.push(metadata::Type::RefMut(Box::new(metadata::Type::Object)));
                param_names.push("innerInterface".to_string());
                out_flags.push(true);
                attr_params.push(None);
            }
            self.out.MethodDef(
                &method_name,
                &metadata::Signature {
                    flags: metadata::MethodCallAttributes::HASTHIS,
                    return_type: returns.clone(),
                    types: param_types.clone(),
                },
                interface_method_flags(),
                method_impl_flags(interface_method_flags()),
            );
            for (index, name) in param_names.iter().enumerate() {
                // Sequence 0 is the return value row; the ABI parameters follow.
                let sequence = if index == 0 { 0 } else { index as u16 };
                let flags = if index == 0 {
                    metadata::ParamAttributes::default()
                } else if out_flags[index] {
                    metadata::ParamAttributes::Out
                } else {
                    metadata::ParamAttributes::In
                };
                let row = self.out.Param(name, sequence, flags);
                if let Some(attrs) = attr_params[index] {
                    self.apply_attributes(writer::HasAttribute::Param(row), attrs)?;
                }
            }
            methods.push((
                method_name,
                param_types,
                out_flags[1..].to_vec(),
                returns.clone(),
                false,
            ));
        }
        let refs: Vec<(&str, &[metadata::Type], &[bool], &metadata::Type, bool)> = methods
            .iter()
            .map(|(name, types, outs, ret, event_remove)| {
                (
                    name.as_str(),
                    types.as_slice(),
                    outs.as_slice(),
                    ret,
                    *event_remove,
                )
            })
            .collect();
        let source_file = self.source_file(&class.name);
        match spec.guid {
            Some((data1, data2, data3, data4)) => {
                guid::emit(&mut self.out, target, data1, data2, data3, data4)
            }
            None => guid::derive_with_source(
                &mut self.out,
                target,
                &spec.namespace,
                &spec.name,
                &refs,
                source_file.as_deref(),
            ),
        }
        Ok(())
    }
}

fn attribute_base_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// MIDL marks every method of an overloaded group with `[overload("Name")]`, so
/// projections can expose C++-style overloads instead of the suffixed ABI names.
fn overload_attribute(name: &str) -> Attribute {
    Attribute {
        name: "overload".to_string(),
        positional: vec![AttrArg::Str(name.to_string())],
        named: Vec::new(),
    }
}

fn method_name_value(attrs: &[Attribute]) -> Option<String> {
    attrs
        .iter()
        .find(|attr| attribute_base_name(&attr.name).eq_ignore_ascii_case("method_name"))
        .and_then(|attr| attr.positional.first())
        .and_then(|arg| match arg {
            AttrArg::Str(value) => Some(value.clone()),
            _ => None,
        })
}

fn is_guid_attribute(attr: &Attribute) -> bool {
    let name = attribute_base_name(&attr.name);
    name.eq_ignore_ascii_case("uuid") || name.eq_ignore_ascii_case("guid")
}

fn is_metadata_control_attribute(attr: &Attribute) -> bool {
    let name = attribute_base_name(&attr.name);
    matches!(
        name.to_ascii_lowercase().as_str(),
        "uuid"
            | "guid"
            | "interface_name"
            | "static_name"
            | "constructor_name"
            | "default_interface"
            | "method_name"
    )
}

/// The name and optional explicit IID of a compiler-synthesized interface.
#[derive(Clone, Debug)]
struct GeneratedInterface {
    namespace: String,
    name: String,
    guid: Option<guid::GuidValue>,
}

impl GeneratedInterface {
    fn local(namespace: &str, name: String) -> Self {
        Self {
            namespace: namespace.to_string(),
            name,
            guid: None,
        }
    }

    fn type_name(&self) -> metadata::TypeName {
        metadata::TypeName {
            namespace: self.namespace.clone(),
            name: self.name.clone(),
            generics: Vec::new(),
        }
    }
}

/// Reads `[interface_name("Full.Name", XXXX-…)]` (or `static_name`/`constructor_name`).
fn named_interface(
    attrs: &[Attribute],
    attribute: &str,
    default_namespace: &str,
) -> Result<Option<GeneratedInterface>, String> {
    let mut result = None;
    for attr in attrs
        .iter()
        .filter(|attr| attribute_base_name(&attr.name).eq_ignore_ascii_case(attribute))
    {
        if result.is_some() {
            return Err(format!(
                "`{attribute}` is specified more than once; a runtimeclass or member group has one synthesized interface of each kind"
            ));
        }
        if attr.positional.len() != 2 {
            return Err(format!(
                "`{attribute}` expects (interface name, IID); found {} argument(s)",
                attr.positional.len()
            ));
        }
        let name = match &attr.positional[0] {
            AttrArg::Str(name) => name.clone(),
            AttrArg::Path(spec) => spec.name.clone(),
            other => {
                return Err(format!(
                    "`{attribute}` expects an interface name string; found {other:?}"
                ))
            }
        };
        let guid = match &attr.positional[1] {
            AttrArg::Guid(text) | AttrArg::Str(text) => parse_guid_text(text)
                .map_err(|error| format!("invalid `{attribute}` IID: {error}"))?,
            other => {
                return Err(format!(
                    "`{attribute}` expects a dashed GUID literal; found {other:?}"
                ))
            }
        };
        let (namespace, name) = match name.rsplit_once('.') {
            Some((namespace, name)) if !namespace.is_empty() && !name.is_empty() => {
                (namespace.to_string(), name.to_string())
            }
            _ if !name.is_empty() => (default_namespace.to_string(), name),
            _ => return Err(format!("`{attribute}` has an empty interface name")),
        };
        result = Some(GeneratedInterface {
            namespace,
            name,
            guid: Some(guid),
        });
    }
    Ok(result)
}

/// Returns the explicitly authored GUID, if any. The MIDL 3 spelling is
/// `[uuid("XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX")]`; the metadata spelling with eleven
/// numeric arguments is accepted as well.
fn explicit_guid(attrs: &[Attribute]) -> Result<Option<guid::GuidValue>, String> {
    let mut guid = None;
    for attr in attrs.iter().filter(|attr| is_guid_attribute(attr)) {
        if guid.is_some() {
            return Err(format!(
                "`{}` is specified more than once; only one GUID may be given",
                attr.name
            ));
        }
        guid = Some(parse_guid_attribute(attr)?);
    }
    Ok(guid)
}

fn parse_guid_attribute(attr: &Attribute) -> Result<guid::GuidValue, String> {
    if attr.positional.len() == 1 {
        if let AttrArg::Str(text) = &attr.positional[0] {
            return parse_guid_text(text).map_err(|error| format!("invalid `uuid`: {error}"));
        }
    }
    if attr.positional.len() == 11 {
        let mut numbers = Vec::with_capacity(11);
        for arg in &attr.positional {
            let AttrArg::Num(value) = arg else {
                return Err(format!(
                    "`uuid` expects a GUID string or eleven numeric arguments; found {arg:?}"
                ));
            };
            numbers.push(*value);
        }
        let data1 = u32::try_from(numbers[0])
            .map_err(|_| "`uuid` Data1 does not fit in UInt32".to_string())?;
        let data2 = u16::try_from(numbers[1])
            .map_err(|_| "`uuid` Data2 does not fit in UInt16".to_string())?;
        let data3 = u16::try_from(numbers[2])
            .map_err(|_| "`uuid` Data3 does not fit in UInt16".to_string())?;
        let mut data4 = [0u8; 8];
        for (index, value) in numbers[3..].iter().enumerate() {
            data4[index] = u8::try_from(*value)
                .map_err(|_| "`uuid` Data4 byte does not fit in UInt8".to_string())?;
        }
        return Ok((data1, data2, data3, data4));
    }
    Err(format!(
        "`uuid` expects a GUID string or eleven numeric arguments; found {} argument(s)",
        attr.positional.len()
    ))
}

fn parse_guid_text(text: &str) -> Result<guid::GuidValue, String> {
    let text = text.trim().trim_matches(|c| c == '{' || c == '}');
    let parts: Vec<&str> = text.split('-').collect();
    if parts.len() != 5 || parts.iter().map(|part| part.len()).ne([8, 4, 4, 4, 12]) {
        return Err(format!(
            "`{text}` is not a dashed GUID (XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX)"
        ));
    }
    let data1 = u32::from_str_radix(parts[0], 16)
        .map_err(|_| format!("`{text}` has an invalid first component"))?;
    let data2 = u16::from_str_radix(parts[1], 16)
        .map_err(|_| format!("`{text}` has an invalid second component"))?;
    let data3 = u16::from_str_radix(parts[2], 16)
        .map_err(|_| format!("`{text}` has an invalid third component"))?;
    let tail = format!("{}{}", parts[3], parts[4]);
    let mut data4 = [0u8; 8];
    for (index, byte) in data4.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&tail[index * 2..index * 2 + 2], 16)
            .map_err(|_| format!("`{text}` has an invalid fourth component"))?;
    }
    Ok((data1, data2, data3, data4))
}

#[derive(Default)]
struct CollectedMembers<'a> {
    all: Vec<&'a Member>,
    instance: Vec<&'a Member>,
    protected: Vec<&'a Member>,
    overridable: Vec<&'a Member>,
    statics: Vec<&'a Member>,
    instance_groups: Vec<(GeneratedInterface, Vec<&'a Member>)>,
    static_groups: Vec<(GeneratedInterface, Vec<&'a Member>)>,
}

fn collect_members<'a>(
    members: &'a [Member],
    namespace: &str,
    out: &mut CollectedMembers<'a>,
) -> Result<(), String> {
    for member in members {
        let Member::Scope { attrs, members, .. } = member else {
            out.all.push(member);
            if is_static(member) {
                out.statics.push(member);
            } else if is_overridable(member) {
                out.overridable.push(member);
            } else if is_protected(member) {
                out.protected.push(member);
            } else {
                out.instance.push(member);
            }
            continue;
        };

        let instance = named_interface(attrs, "interface_name", namespace)?;
        let statics = named_interface(attrs, "static_name", namespace)?;
        if attrs
            .iter()
            .any(|attr| attribute_base_name(&attr.name).eq_ignore_ascii_case("constructor_name"))
        {
            return Err(
                "`constructor_name` on a member group is not supported; put it on the runtimeclass"
                    .to_string(),
            );
        }

        if instance.is_none() && statics.is_none() {
            collect_members(members, namespace, out)?;
            continue;
        }

        // Members in a named group are split by kind. Nested groups keep their own names.
        let mut group = CollectedMembers::default();
        collect_members(members, namespace, &mut group)?;
        out.all.extend(group.all);
        out.overridable.extend(group.overridable);
        out.protected.extend(group.protected);
        match instance {
            Some(spec) => out.instance_groups.push((spec, group.instance)),
            None => out.instance.extend(group.instance),
        }
        match statics {
            Some(spec) => out.static_groups.push((spec, group.statics)),
            None => out.statics.extend(group.statics),
        }
        out.instance_groups.extend(group.instance_groups);
        out.static_groups.extend(group.static_groups);
    }
    Ok(())
}

fn flatten_enum_values<'a>(values: &'a [idl::EnumValue], out: &mut Vec<&'a idl::EnumValue>) {
    for value in values {
        if value.nested.is_empty() {
            out.push(value);
        } else {
            flatten_enum_values(&value.nested, out);
        }
    }
}

fn interface_bases(tn: &metadata::TypeName) -> Vec<metadata::TypeName> {
    if tn.namespace != "Windows.Foundation.Collections" {
        return Vec::new();
    }
    let g = &tn.generics;
    let make = |name: &str, generics: Vec<metadata::Type>| metadata::TypeName {
        namespace: tn.namespace.clone(),
        name: name.to_string(),
        generics,
    };
    match (tn.name.as_str(), g.len()) {
        ("IObservableVector", 1) => vec![make("IVector", g.clone()), make("IIterable", g.clone())],
        ("IVector" | "IVectorView", 1) => vec![make("IIterable", g.clone())],
        ("IObservableMap", 2) => {
            let pair = metadata::Type::ClassName(metadata::TypeName {
                namespace: tn.namespace.clone(),
                name: "IKeyValuePair`2".to_string(),
                generics: g.clone(),
            });
            vec![make("IMap", g.clone()), make("IIterable", vec![pair])]
        }
        ("IMap" | "IMapView", 2) => {
            let pair = metadata::Type::ClassName(metadata::TypeName {
                namespace: tn.namespace.clone(),
                name: "IKeyValuePair`2".to_string(),
                generics: g.clone(),
            });
            vec![make("IIterable", vec![pair])]
        }
        _ => Vec::new(),
    }
}

fn expand_interface(
    tn: &metadata::TypeName,
    out: &mut Vec<metadata::TypeName>,
    seen: &mut std::collections::HashSet<String>,
) {
    let key = format!("{}.{}{:?}", tn.namespace, tn.name, tn.generics);
    if !seen.insert(key) {
        return;
    }
    out.push(tn.clone());
    for base in interface_bases(tn) {
        expand_interface(&base, out, seen);
    }
}

fn is_overridable(member: &Member) -> bool {
    match member {
        Member::Method { overridable, .. } | Member::Property { overridable, .. } => *overridable,
        _ => false,
    }
}

fn is_protected(member: &Member) -> bool {
    match member {
        Member::Method { protected, .. } | Member::Property { protected, .. } => *protected,
        _ => false,
    }
}

fn is_static(member: &Member) -> bool {
    match member {
        Member::Property { is_static, .. }
        | Member::Event { is_static, .. }
        | Member::Method { is_static, .. } => *is_static,
        Member::Scope { .. } => false,
    }
}

fn method_impl_flags(flags: metadata::MethodAttributes) -> metadata::MethodImplAttributes {
    if flags.contains(metadata::MethodAttributes::Abstract) {
        metadata::MethodImplAttributes(0)
    } else {
        metadata::MethodImplAttributes::Runtime
    }
}

fn interface_method_flags() -> metadata::MethodAttributes {
    // Factory/ordinary methods are not accessors: no `SpecialName` (CsWinRT would treat
    // them as property/event accessors and project an empty interface).
    metadata::MethodAttributes::Public
        | metadata::MethodAttributes::Virtual
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::NewSlot
        | metadata::MethodAttributes::Abstract
}

fn interface_member_flags() -> metadata::MethodAttributes {
    metadata::MethodAttributes::Public
        | metadata::MethodAttributes::Virtual
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::NewSlot
        | metadata::MethodAttributes::Abstract
        | metadata::MethodAttributes::SpecialName
}

fn class_member_flags() -> metadata::MethodAttributes {
    // `Final` (0x20) is not exposed as a constant by windows-metadata.
    metadata::MethodAttributes::Public
        | metadata::MethodAttributes(0x20)
        | metadata::MethodAttributes::Virtual
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::NewSlot
        | metadata::MethodAttributes::SpecialName
}

fn instance_method_flags() -> metadata::MethodAttributes {
    metadata::MethodAttributes::Public
        | metadata::MethodAttributes(0x20)
        | metadata::MethodAttributes::Virtual
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::NewSlot
}

fn instance_overridable_property_flags() -> metadata::MethodAttributes {
    // MIDLRT emits overridable accessors as protected virtual without Final.
    metadata::MethodAttributes(0x4)
        | metadata::MethodAttributes::Virtual
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::NewSlot
        | metadata::MethodAttributes::SpecialName
}

fn instance_overridable_method_flags() -> metadata::MethodAttributes {
    metadata::MethodAttributes(0x4)
        | metadata::MethodAttributes::Virtual
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::NewSlot
}

fn instance_protected_property_flags() -> metadata::MethodAttributes {
    // Family accessor methods additionally carry SpecialName so projections see a property.
    metadata::MethodAttributes(0x4)
        | metadata::MethodAttributes(0x20)
        | metadata::MethodAttributes::Virtual
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::NewSlot
        | metadata::MethodAttributes::SpecialName
}

fn instance_protected_method_flags() -> metadata::MethodAttributes {
    metadata::MethodAttributes(0x4)
        | metadata::MethodAttributes(0x20)
        | metadata::MethodAttributes::Virtual
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::NewSlot
}

fn class_method_flags() -> metadata::MethodAttributes {
    metadata::MethodAttributes::Public
        | metadata::MethodAttributes::Static
        | metadata::MethodAttributes::HideBySig
}

fn static_member_flags() -> metadata::MethodAttributes {
    metadata::MethodAttributes::Public
        | metadata::MethodAttributes::Static
        | metadata::MethodAttributes::HideBySig
        | metadata::MethodAttributes::SpecialName
}

/// `[noexcept]` on a property applies to its accessors; the marker goes on the methods.
fn is_noexcept(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| attr.name.eq_ignore_ascii_case("noexcept"))
}

fn has_webhosthidden(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| attribute_base_name(&attr.name).eq_ignore_ascii_case("webhosthidden"))
}
