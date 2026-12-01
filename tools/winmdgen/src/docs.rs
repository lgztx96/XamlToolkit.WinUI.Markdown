//! Writes IntelliSense XML for IDL declarations.
//!
//! `DocLanguage::Winrt` keeps MIDL type names; `DocLanguage::Csharp` applies CsWinRT's
//! projection mappings. Plain text is wrapped in `<summary>`; XML fragments pass through.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::idl::{
    Class, Delegate, Enum, EnumValue, Field, Idl, Interface, Member, Namespace, Param, Struct,
    TypeSpec,
};

/// Type names used inside member IDs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DocLanguage {
    /// MIDL/WinRT names.
    Winrt,
    /// CsWinRT projection names.
    #[default]
    Csharp,
}

/// Options for the documentation writer.
#[derive(Debug, Clone)]
pub struct DocOptions {
    pub language: DocLanguage,
    /// `<assembly><name>` value; IDEs match the XML file by file name.
    pub assembly_name: Option<String>,
    /// Emit empty entries for undocumented declarations.
    pub include_undocumented: bool,
}

impl Default for DocOptions {
    fn default() -> Self {
        Self {
            language: DocLanguage::default(),
            assembly_name: None,
            include_undocumented: false,
        }
    }
}

/// Writes the documentation XML for `idl`.
pub fn write(idl: &Idl, path: &Path, options: &DocOptions) -> Result<(), String> {
    let xml = render(idl, options);
    std::fs::write(path, xml).map_err(|error| format!("cannot write `{}`: {error}", path.display()))
}

/// Renders the documentation XML for `idl`.
pub fn render(idl: &Idl, options: &DocOptions) -> String {
    let mut entries = Vec::new();
    for namespace in &idl.namespaces {
        render_namespace(namespace, &namespace.name, options, &mut entries);
    }

    let assembly = options.assembly_name.as_deref().unwrap_or_default();
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<doc>\n");
    out.push_str("    <assembly>\n        <name>");
    out.push_str(&escape_text(assembly));
    out.push_str("</name>\n    </assembly>\n    <members>\n");
    for entry in &entries {
        out.push_str("        <member name=\"");
        out.push_str(&escape_attribute(&entry.id));
        out.push('"');
        if entry.doc.is_empty() {
            out.push_str(" />\n");
            continue;
        }
        out.push_str(">\n");
        for line in entry.doc.lines() {
            if line.is_empty() {
                out.push('\n');
            } else {
                out.push_str("            ");
                out.push_str(line);
                out.push('\n');
            }
        }
        out.push_str("        </member>\n");
    }
    out.push_str("    </members>\n</doc>\n");
    out
}

struct Entry {
    id: String,
    /// Empty only when `include_undocumented` requested a self-closing entry.
    doc: String,
}

fn render_namespace(
    namespace: &Namespace,
    full_name: &str,
    options: &DocOptions,
    entries: &mut Vec<Entry>,
) {
    let types = TypeNames::new(full_name, namespace, options.language);
    for class in &namespace.classes {
        render_class(class, full_name, &types, options, entries);
    }
    for interface in &namespace.interfaces {
        render_interface(interface, full_name, &types, options, entries);
    }
    for delegate in &namespace.delegates {
        render_delegate(delegate, full_name, options, entries);
    }
    for value in &namespace.enums {
        render_enum(value, full_name, options, entries);
    }
    for value in &namespace.structs {
        render_struct(value, full_name, options, entries);
    }
    for nested in &namespace.namespaces {
        let nested_name = format!("{full_name}.{}", nested.name);
        render_namespace(nested, &nested_name, options, entries);
    }
}

fn render_class(
    class: &Class,
    namespace: &str,
    types: &TypeNames<'_>,
    options: &DocOptions,
    entries: &mut Vec<Entry>,
) {
    let name = format!("{namespace}.{}", class.name);
    push(entries, format!("T:{name}"), &class.doc, options);
    for ctor in &class.ctors {
        push(
            entries,
            format!("M:{name}.#ctor{}", render_params(&ctor.params, types)),
            &ctor.doc,
            options,
        );
    }
    for member in &class.members {
        render_member(member, &name, types, options, entries);
    }
}

fn render_interface(
    interface: &Interface,
    namespace: &str,
    types: &TypeNames<'_>,
    options: &DocOptions,
    entries: &mut Vec<Entry>,
) {
    let name = format!("{namespace}.{}", interface.name);
    push(entries, format!("T:{name}"), &interface.doc, options);
    for member in &interface.members {
        render_member(member, &name, types, options, entries);
    }
}

fn render_delegate(
    delegate: &Delegate,
    namespace: &str,
    options: &DocOptions,
    entries: &mut Vec<Entry>,
) {
    let name = format!("{namespace}.{}", delegate.name);
    push(entries, format!("T:{name}"), &delegate.doc, options);
}

fn render_enum(value: &Enum, namespace: &str, options: &DocOptions, entries: &mut Vec<Entry>) {
    let name = format!("{namespace}.{}", value.name);
    push(entries, format!("T:{name}"), &value.doc, options);
    render_enum_values(&value.values, &name, options, entries);
}

fn render_enum_values(
    values: &[EnumValue],
    enum_name: &str,
    options: &DocOptions,
    entries: &mut Vec<Entry>,
) {
    for value in values {
        if value.nested.is_empty() {
            push(
                entries,
                format!("F:{enum_name}.{}", value.name),
                &value.doc,
                options,
            );
        } else {
            // Enum groups only scope the constants; the metadata (and the projection)
            // exposes the nested values directly on the enum.
            render_enum_values(&value.nested, enum_name, options, entries);
        }
    }
}

fn render_struct(value: &Struct, namespace: &str, options: &DocOptions, entries: &mut Vec<Entry>) {
    let name = format!("{namespace}.{}", value.name);
    push(entries, format!("T:{name}"), &value.doc, options);
    for field in &value.fields {
        render_field(field, &name, options, entries);
    }
}

fn render_member(
    member: &Member,
    type_name: &str,
    types: &TypeNames<'_>,
    options: &DocOptions,
    entries: &mut Vec<Entry>,
) {
    match member {
        Member::Property { doc, name, .. } => {
            push(entries, format!("P:{type_name}.{name}"), doc, options);
        }
        Member::Event { doc, name, .. } => {
            push(entries, format!("E:{type_name}.{name}"), doc, options);
        }
        Member::Method {
            doc, name, params, ..
        } => {
            push(
                entries,
                format!("M:{type_name}.{name}{}", render_params(params, types)),
                doc,
                options,
            );
        }
        Member::Scope { members, .. } => {
            for member in members {
                render_member(member, type_name, types, options, entries);
            }
        }
    }
}

fn render_field(field: &Field, type_name: &str, options: &DocOptions, entries: &mut Vec<Entry>) {
    push(
        entries,
        format!("F:{type_name}.{}", field.name),
        &field.doc,
        options,
    );
}

fn render_params(params: &[Param], types: &TypeNames<'_>) -> String {
    if params.is_empty() {
        return String::new();
    }
    let mut out = String::from("(");
    for (index, param) in params.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&types.render(&param.ty));
        // XML documentation IDs mark by-ref parameters (including WinRT `out`) with `@`.
        if param.out || param.is_ref {
            out.push('@');
        }
    }
    out.push(')');
    out
}

fn push(entries: &mut Vec<Entry>, id: String, doc: &Option<String>, options: &DocOptions) {
    match doc.as_deref().map(str::trim).filter(|doc| !doc.is_empty()) {
        Some(doc) => entries.push(Entry {
            id,
            doc: render_doc(doc),
        }),
        None if options.include_undocumented => entries.push(Entry {
            id,
            doc: String::new(),
        }),
        None => {}
    }
}

fn render_doc(doc: &str) -> String {
    if looks_like_xml(doc) {
        doc.to_string()
    } else {
        format!("<summary>{}</summary>", escape_text(doc))
    }
}

/// True when the block contains an XML tag, in which case it is emitted as written. A
/// plain-text block is wrapped in `<summary>`.
fn looks_like_xml(doc: &str) -> bool {
    let bytes = doc.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'<' {
            continue;
        }
        match bytes.get(index + 1) {
            Some(next) if next.is_ascii_alphabetic() || matches!(next, b'/' | b'!' | b'?') => {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn escape_attribute(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Formats type names for member IDs.
struct TypeNames<'a> {
    namespace: &'a str,
    local: HashSet<&'a str>,
    typedefs: HashMap<&'a str, &'a TypeSpec>,
    language: DocLanguage,
}

impl<'a> TypeNames<'a> {
    fn new(namespace: &'a str, value: &'a Namespace, language: DocLanguage) -> Self {
        let local = value
            .classes
            .iter()
            .map(|value| value.name.as_str())
            .chain(value.interfaces.iter().map(|value| value.name.as_str()))
            .chain(value.delegates.iter().map(|value| value.name.as_str()))
            .chain(value.enums.iter().map(|value| value.name.as_str()))
            .chain(value.structs.iter().map(|value| value.name.as_str()))
            .collect();
        let typedefs = value
            .typedefs
            .iter()
            .map(|value| (value.name.as_str(), &value.ty))
            .collect();
        Self {
            namespace,
            local,
            typedefs,
            language,
        }
    }

    fn render(&self, ty: &TypeSpec) -> String {
        self.render_resolved(&self.resolve(ty, 0))
    }

    fn resolve(&self, ty: &TypeSpec, depth: usize) -> TypeSpec {
        if depth > 32 {
            return ty.clone();
        }
        if let Some(underlying) = self.typedefs.get(ty.name.as_str()) {
            let mut resolved = self.resolve(underlying, depth + 1);
            resolved.array |= ty.array;
            return resolved;
        }
        TypeSpec {
            name: self.qualify(&ty.name),
            generics: ty
                .generics
                .iter()
                .map(|generic| self.resolve(generic, depth + 1))
                .collect(),
            array: ty.array,
        }
    }

    fn render_resolved(&self, ty: &TypeSpec) -> String {
        let mut out = match self.language {
            DocLanguage::Winrt => ty.name.clone(),
            DocLanguage::Csharp => csharp_type_name(&ty.name, ty.generics.len()),
        };
        if !ty.generics.is_empty() {
            out.push('{');
            for (index, generic) in ty.generics.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&self.render_resolved(generic));
            }
            out.push('}');
        }
        if ty.array {
            out.push_str("[]");
        }
        out
    }

    fn qualify(&self, name: &str) -> String {
        if is_primitive(name) || name.contains('.') {
            return name.to_string();
        }
        if self.local.contains(name) {
            return format!("{}.{}", self.namespace, name);
        }
        // Restore the namespace of standard WinRT types MIDL lets you write bare.
        standard_winrt_name(name).map_or_else(|| name.to_string(), str::to_string)
    }
}

fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "Boolean"
            | "Char16"
            | "Int8"
            | "Int16"
            | "Int32"
            | "Int64"
            | "UInt8"
            | "UInt16"
            | "UInt32"
            | "UInt64"
            | "Single"
            | "Double"
            | "String"
            | "Guid"
            | "Object"
    )
}

/// Adds the namespace MIDL allows to be omitted (`IVector`, `Uri`, …).
fn standard_winrt_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "IIterable" => "Windows.Foundation.Collections.IIterable",
        "IIterator" => "Windows.Foundation.Collections.IIterator",
        "IVector" => "Windows.Foundation.Collections.IVector",
        "IVectorView" => "Windows.Foundation.Collections.IVectorView",
        "IMap" => "Windows.Foundation.Collections.IMap",
        "IMapView" => "Windows.Foundation.Collections.IMapView",
        "IKeyValuePair" => "Windows.Foundation.Collections.IKeyValuePair",
        "IReference" => "Windows.Foundation.IReference",
        "IAsyncOperation" => "Windows.Foundation.IAsyncOperation",
        "IAsyncAction" => "Windows.Foundation.IAsyncAction",
        "IAsyncOperationWithProgress" => "Windows.Foundation.IAsyncOperationWithProgress",
        "IAsyncActionWithProgress" => "Windows.Foundation.IAsyncActionWithProgress",
        "EventHandler" => "Windows.Foundation.EventHandler",
        "TypedEventHandler" => "Windows.Foundation.TypedEventHandler",
        "Uri" => "Windows.Foundation.Uri",
        "DateTime" => "Windows.Foundation.DateTime",
        "TimeSpan" => "Windows.Foundation.TimeSpan",
        "HResult" => "Windows.Foundation.HResult",
        "IClosable" => "Windows.Foundation.IClosable",
        "EventRegistrationToken" => "Windows.Foundation.EventRegistrationToken",
        _ => return None,
    })
}

/// C# names for WinRT primitives.
fn csharp_primitive(name: &str) -> Option<&'static str> {
    Some(match name {
        "Boolean" => "System.Boolean",
        "Char16" => "System.Char",
        "Int8" => "System.SByte",
        "Int16" => "System.Int16",
        "Int32" => "System.Int32",
        "Int64" => "System.Int64",
        "UInt8" => "System.Byte",
        "UInt16" => "System.UInt16",
        "UInt32" => "System.UInt32",
        "UInt64" => "System.UInt64",
        "Single" => "System.Single",
        "Double" => "System.Double",
        "String" => "System.String",
        "Guid" => "System.Guid",
        "Object" => "System.Object",
        _ => return None,
    })
}

/// CsWinRT's custom ABI type mappings (`Projections.CustomTypeMappings.tt`).
const CSHARP_TYPE_MAPPINGS: &[(&str, usize, &str)] = &[
    // Windows.Foundation and collections.
    (
        "Windows.Foundation.EventRegistrationToken",
        0,
        "WinRT.EventRegistrationToken",
    ),
    ("Windows.Foundation.IReference", 1, "System.Nullable"),
    ("Windows.Foundation.DateTime", 0, "System.DateTimeOffset"),
    ("Windows.Foundation.TimeSpan", 0, "System.TimeSpan"),
    ("Windows.Foundation.HResult", 0, "System.Exception"),
    ("Windows.Foundation.Uri", 0, "System.Uri"),
    ("Windows.Foundation.IClosable", 0, "System.IDisposable"),
    ("Windows.Foundation.EventHandler", 1, "System.EventHandler"),
    (
        "Windows.Foundation.Collections.IKeyValuePair",
        2,
        "System.Collections.Generic.KeyValuePair",
    ),
    (
        "Windows.Foundation.Collections.IIterable",
        1,
        "System.Collections.Generic.IEnumerable",
    ),
    (
        "Windows.Foundation.Collections.IIterator",
        1,
        "System.Collections.Generic.IEnumerator",
    ),
    (
        "Windows.Foundation.Collections.IVector",
        1,
        "System.Collections.Generic.IList",
    ),
    (
        "Windows.Foundation.Collections.IVectorView",
        1,
        "System.Collections.Generic.IReadOnlyList",
    ),
    (
        "Windows.Foundation.Collections.IMap",
        2,
        "System.Collections.Generic.IDictionary",
    ),
    (
        "Windows.Foundation.Collections.IMapView",
        2,
        "System.Collections.Generic.IReadOnlyDictionary",
    ),
    // Windows.Foundation.Numerics.
    (
        "Windows.Foundation.Numerics.Matrix3x2",
        0,
        "System.Numerics.Matrix3x2",
    ),
    (
        "Windows.Foundation.Numerics.Matrix4x4",
        0,
        "System.Numerics.Matrix4x4",
    ),
    (
        "Windows.Foundation.Numerics.Plane",
        0,
        "System.Numerics.Plane",
    ),
    (
        "Windows.Foundation.Numerics.Quaternion",
        0,
        "System.Numerics.Quaternion",
    ),
    (
        "Windows.Foundation.Numerics.Vector2",
        0,
        "System.Numerics.Vector2",
    ),
    (
        "Windows.Foundation.Numerics.Vector3",
        0,
        "System.Numerics.Vector3",
    ),
    (
        "Windows.Foundation.Numerics.Vector4",
        0,
        "System.Numerics.Vector4",
    ),
    // WinUI 3 XAML interop types.
    (
        "Microsoft.UI.Xaml.Data.DataErrorsChangedEventArgs",
        0,
        "System.ComponentModel.DataErrorsChangedEventArgs",
    ),
    (
        "Microsoft.UI.Xaml.Data.PropertyChangedEventArgs",
        0,
        "System.ComponentModel.PropertyChangedEventArgs",
    ),
    (
        "Microsoft.UI.Xaml.Data.INotifyDataErrorInfo",
        0,
        "System.ComponentModel.INotifyDataErrorInfo",
    ),
    (
        "Microsoft.UI.Xaml.Data.INotifyPropertyChanged",
        0,
        "System.ComponentModel.INotifyPropertyChanged",
    ),
    (
        "Microsoft.UI.Xaml.Input.ICommand",
        0,
        "System.Windows.Input.ICommand",
    ),
    (
        "Microsoft.UI.Xaml.Interop.ICommand",
        0,
        "System.Windows.Input.ICommand",
    ),
    ("Microsoft.UI.Xaml.Interop.TypeName", 0, "System.Type"),
    ("Windows.UI.Xaml.Interop.TypeName", 0, "System.Type"),
    (
        "Microsoft.UI.Xaml.IXamlServiceProvider",
        0,
        "System.IServiceProvider",
    ),
    (
        "Microsoft.UI.Xaml.Interop.IBindableIterable",
        0,
        "System.Collections.IEnumerable",
    ),
    (
        "Microsoft.UI.Xaml.Interop.IBindableVector",
        0,
        "System.Collections.IList",
    ),
    (
        "Microsoft.UI.Xaml.Interop.INotifyCollectionChanged",
        0,
        "System.Collections.Specialized.INotifyCollectionChanged",
    ),
    (
        "Microsoft.UI.Xaml.Interop.NotifyCollectionChangedAction",
        0,
        "System.Collections.Specialized.NotifyCollectionChangedAction",
    ),
    (
        "Microsoft.UI.Xaml.Interop.NotifyCollectionChangedEventArgs",
        0,
        "System.Collections.Specialized.NotifyCollectionChangedEventArgs",
    ),
    // The same public types when the projection uses the UWP/System XAML projection.
    (
        "Windows.UI.Xaml.Data.PropertyChangedEventArgs",
        0,
        "System.ComponentModel.PropertyChangedEventArgs",
    ),
    (
        "Windows.UI.Xaml.Data.PropertyChangedEventHandler",
        0,
        "System.ComponentModel.PropertyChangedEventHandler",
    ),
    (
        "Windows.UI.Xaml.Data.INotifyPropertyChanged",
        0,
        "System.ComponentModel.INotifyPropertyChanged",
    ),
    (
        "Windows.UI.Xaml.Interop.ICommand",
        0,
        "System.Windows.Input.ICommand",
    ),
    (
        "Windows.UI.Xaml.Interop.IBindableIterable",
        0,
        "System.Collections.IEnumerable",
    ),
    (
        "Windows.UI.Xaml.Interop.IBindableVector",
        0,
        "System.Collections.IList",
    ),
    (
        "Windows.UI.Xaml.Interop.INotifyCollectionChanged",
        0,
        "System.Collections.Specialized.INotifyCollectionChanged",
    ),
    (
        "Windows.UI.Xaml.Interop.NotifyCollectionChangedAction",
        0,
        "System.Collections.Specialized.NotifyCollectionChangedAction",
    ),
    (
        "Windows.UI.Xaml.Interop.NotifyCollectionChangedEventArgs",
        0,
        "System.Collections.Specialized.NotifyCollectionChangedEventArgs",
    ),
    (
        "Windows.UI.Xaml.Interop.NotifyCollectionChangedEventHandler",
        0,
        "System.Collections.Specialized.NotifyCollectionChangedEventHandler",
    ),
];

fn csharp_type_name(name: &str, arity: usize) -> String {
    if let Some(primitive) = csharp_primitive(name) {
        return primitive.to_string();
    }
    CSHARP_TYPE_MAPPINGS
        .iter()
        .find(|(winrt, mapped_arity, _)| *winrt == name && *mapped_arity == arity)
        .map_or_else(|| name.to_string(), |(_, _, csharp)| (*csharp).to_string())
}
