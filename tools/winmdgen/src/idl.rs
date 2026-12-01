//! MIDL 3 parser.
//!
//! The grammar lives in `idl.pest` and follows the MIDL 3 grammar used by the MIDL
//! language server (`server/src/midl.pegjs`). It covers namespaces, runtime classes,
//! interfaces, delegates, enums, structs, typedefs, API contracts, attributes (including
//! named arguments and `System.Type` values), preprocessor lines, imports and comments.
//!
//! The parser is syntax-only: semantic checks and the metadata writer live in `emit.rs`.

use pest::iterators::Pair;
use pest::Parser;

#[derive(pest_derive::Parser)]
#[grammar = "idl.pest"]
struct IdlParser;

#[derive(Debug, Clone)]
pub struct Idl {
    /// Paths from file-level `import "…";` declarations, in source order.
    pub imports: Vec<String>,
    pub namespaces: Vec<Namespace>,
}

#[derive(Debug, Clone)]
pub struct Namespace {
    pub name: String,
    pub attrs: Vec<Attribute>,
    /// Paths from `import "…";` declarations inside this namespace, in source order.
    pub imports: Vec<String>,
    pub classes: Vec<Class>,
    pub delegates: Vec<Delegate>,
    pub interfaces: Vec<Interface>,
    pub enums: Vec<Enum>,
    pub structs: Vec<Struct>,
    pub typedefs: Vec<Typedef>,
    pub contracts: Vec<ApiContract>,
    pub namespaces: Vec<Namespace>,
}

impl Namespace {
    fn new(name: String, attrs: Vec<Attribute>) -> Self {
        Self {
            name,
            attrs,
            imports: Vec::new(),
            classes: Vec::new(),
            delegates: Vec::new(),
            interfaces: Vec::new(),
            enums: Vec::new(),
            structs: Vec::new(),
            typedefs: Vec::new(),
            contracts: Vec::new(),
            namespaces: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Class {
    pub name: String,
    /// The declared base class or default interfaces, in source order.
    pub extends: Vec<Extends>,
    pub unsealed: bool,
    pub is_static: bool,
    pub attrs: Vec<Attribute>,
    pub ctors: Vec<Ctor>,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone)]
pub struct Extends {
    pub ty: TypeSpec,
    pub attrs: Vec<Attribute>,
}

#[derive(Debug, Clone)]
pub struct Ctor {
    pub attrs: Vec<Attribute>,
    pub params: Vec<Param>,
    pub protected: bool,
}

#[derive(Debug, Clone)]
pub enum Member {
    Property {
        attrs: Vec<Attribute>,
        name: String,
        ty: TypeSpec,
        get: bool,
        set: bool,
        is_static: bool,
        protected: bool,
        overridable: bool,
    },
    Event {
        attrs: Vec<Attribute>,
        name: String,
        ty: TypeSpec,
        is_static: bool,
    },
    Method {
        attrs: Vec<Attribute>,
        name: String,
        ret: TypeSpec,
        params: Vec<Param>,
        is_static: bool,
        protected: bool,
        overridable: bool,
    },
    /// A `{ ... }` member block; its members belong to the enclosing class.
    Scope {
        attrs: Vec<Attribute>,
        members: Vec<Member>,
    },
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: TypeSpec,
    pub out: bool,
    pub is_ref: bool,
    pub attrs: Vec<Attribute>,
}

#[derive(Debug, Clone)]
pub struct Delegate {
    pub name: String,
    pub ret: TypeSpec,
    pub params: Vec<Param>,
    pub attrs: Vec<Attribute>,
}

#[derive(Debug, Clone)]
pub struct Interface {
    pub name: String,
    pub attrs: Vec<Attribute>,
    pub extends: Vec<Extends>,
    pub requires: Vec<Extends>,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone)]
pub struct Enum {
    pub name: String,
    pub attrs: Vec<Attribute>,
    pub values: Vec<EnumValue>,
}

#[derive(Debug, Clone)]
pub struct EnumValue {
    pub name: String,
    pub value: Option<i64>,
    pub attrs: Vec<Attribute>,
    pub nested: Vec<EnumValue>,
}

#[derive(Debug, Clone)]
pub struct Struct {
    pub name: String,
    pub attrs: Vec<Attribute>,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub ty: TypeSpec,
    pub attrs: Vec<Attribute>,
    pub is_static: bool,
}

#[derive(Debug, Clone)]
pub struct Typedef {
    pub name: String,
    pub ty: TypeSpec,
    pub attrs: Vec<Attribute>,
}

#[derive(Debug, Clone)]
pub struct ApiContract {
    pub name: String,
    pub attrs: Vec<Attribute>,
}

#[derive(Debug, Clone)]
pub struct Attribute {
    pub name: String,
    pub positional: Vec<AttrArg>,
    pub named: Vec<(String, AttrArg)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttrArg {
    /// A type name (for `System.Type` arguments) or an enum member.
    Path(TypeSpec),
    Str(String),
    Num(i64),
    Float(f64),
    Bool(bool),
    /// A bare dashed GUID literal used by `interface_name`, `static_name` and
    /// `constructor_name`.
    Guid(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeSpec {
    pub name: String,
    pub generics: Vec<TypeSpec>,
    pub array: bool,
}

pub fn parse(src: &str) -> Result<Idl, String> {
    let mut pairs = IdlParser::parse(Rule::file, src).map_err(|error| error.to_string())?;
    let file = pairs
        .next()
        .ok_or_else(|| "the parser produced no file".to_string())?;
    let mut imports = Vec::new();
    let mut namespaces = Vec::new();
    let mut attrs = Vec::new();

    for pair in file.into_inner() {
        match pair.as_rule() {
            Rule::import_decl => imports.push(lower_import(pair)?),
            Rule::attributes => attrs = lower_attributes(pair)?,
            Rule::namespace => {
                namespaces.push(lower_namespace(pair, std::mem::take(&mut attrs))?);
            }
            Rule::EOI => {}
            other => return Err(format!("unexpected top-level rule {other:?}")),
        }
    }
    if !attrs.is_empty() {
        return Err("attributes are not followed by a namespace".to_string());
    }
    Ok(Idl {
        imports,
        namespaces,
    })
}

fn lower_import(pair: Pair<Rule>) -> Result<String, String> {
    pair.into_inner()
        .find(|inner| inner.as_rule() == Rule::string)
        .map(|inner| unescape(inner.as_str()))
        .ok_or_else(|| "import declaration has no file name".to_string())
}

fn lower_namespace(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Namespace, String> {
    let mut inner = pair.into_inner();
    let _keyword = expect_rule(&mut inner, Rule::namespace_kw, "namespace")?;
    let name = expect_rule(&mut inner, Rule::type_path, "namespace name")?
        .as_str()
        .to_string();
    let mut namespace = Namespace::new(name, attrs);

    for member in inner {
        lower_member(&mut namespace, member)?;
    }
    Ok(namespace)
}

fn lower_member(namespace: &mut Namespace, pair: Pair<Rule>) -> Result<(), String> {
    debug_assert_eq!(pair.as_rule(), Rule::member);
    let mut attrs = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::import_decl => namespace.imports.push(lower_import(inner)?),
            Rule::attributes => attrs = lower_attributes(inner)?,
            Rule::namespace => {
                namespace
                    .namespaces
                    .push(lower_namespace(inner, std::mem::take(&mut attrs))?);
            }
            Rule::class_decl => {
                namespace
                    .classes
                    .push(lower_class(inner, std::mem::take(&mut attrs))?);
            }
            Rule::delegate_decl => {
                namespace
                    .delegates
                    .push(lower_delegate(inner, std::mem::take(&mut attrs))?);
            }
            Rule::interface_decl => {
                namespace
                    .interfaces
                    .push(lower_interface(inner, std::mem::take(&mut attrs))?);
            }
            Rule::enum_decl => {
                namespace
                    .enums
                    .push(lower_enum(inner, std::mem::take(&mut attrs))?);
            }
            Rule::struct_decl => {
                namespace
                    .structs
                    .push(lower_struct(inner, std::mem::take(&mut attrs))?);
            }
            Rule::typedef_decl => {
                namespace
                    .typedefs
                    .push(lower_typedef(inner, std::mem::take(&mut attrs))?);
            }
            Rule::apicontract_decl => namespace.contracts.push(ApiContract {
                name: identifier_from(inner)?,
                attrs: std::mem::take(&mut attrs),
            }),
            // Attribute declarations are parsed for completeness but do not produce
            // WinRT metadata.
            Rule::attribute_decl => {
                let _ = inner.into_inner();
            }
            other => return Err(format!("unexpected declaration {other:?}")),
        }
    }
    Ok(())
}

fn lower_class(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Class, String> {
    let mut is_static = false;
    let mut unsealed = false;
    let mut name = String::new();
    let mut extends = Vec::new();
    let mut ctors = Vec::new();
    let mut members = Vec::new();

    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::static_kw => is_static = true,
            Rule::unsealed_kw => unsealed = true,
            Rule::runtimeclass_kw => {}
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::extends_list => extends = lower_extends(inner)?,
            Rule::class_member => lower_class_member(inner, &name, &mut ctors, &mut members)?,
            _ => {}
        }
    }
    Ok(Class {
        name,
        extends,
        unsealed,
        is_static,
        attrs,
        ctors,
        members,
    })
}

fn lower_extends(pair: Pair<Rule>) -> Result<Vec<Extends>, String> {
    pair.into_inner()
        .map(lower_extends_item)
        .collect::<Result<Vec<_>, _>>()
}

fn lower_extends_item(pair: Pair<Rule>) -> Result<Extends, String> {
    let mut attrs = Vec::new();
    let mut ty = None;
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::attributes => attrs = lower_attributes(inner)?,
            Rule::r#type => ty = Some(lower_type(inner)?),
            other => return Err(format!("unexpected extends rule {other:?}")),
        }
    }
    Ok(Extends {
        ty: ty.ok_or_else(|| "missing extends type".to_string())?,
        attrs,
    })
}

fn lower_class_member(
    pair: Pair<Rule>,
    class_name: &str,
    ctors: &mut Vec<Ctor>,
    members: &mut Vec<Member>,
) -> Result<(), String> {
    let mut attrs = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::attributes => attrs = lower_attributes(inner)?,
            Rule::ctor_decl => {
                ctors.push(lower_ctor(inner, class_name, std::mem::take(&mut attrs))?)
            }
            Rule::method_decl => members.push(lower_method(inner, std::mem::take(&mut attrs))?),
            Rule::property_decl => members.push(lower_property(inner, std::mem::take(&mut attrs))?),
            Rule::event_decl => members.push(lower_event(inner, std::mem::take(&mut attrs))?),
            Rule::class_field_decl => {
                members.extend(lower_class_field(inner, std::mem::take(&mut attrs))?)
            }
            Rule::scope_block => {
                let mut scoped = Vec::new();
                for scoped_member in inner.into_inner() {
                    lower_class_member(scoped_member, class_name, ctors, &mut scoped)?;
                }
                members.push(Member::Scope {
                    attrs: std::mem::take(&mut attrs),
                    members: scoped,
                });
            }
            other => return Err(format!("unexpected class member {other:?}")),
        }
    }
    Ok(())
}

fn lower_ctor(pair: Pair<Rule>, class_name: &str, attrs: Vec<Attribute>) -> Result<Ctor, String> {
    let mut protected = false;
    let mut name = String::new();
    let mut params = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::protected_kw => protected = true,
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::params => params = lower_params(inner)?,
            _ => {}
        }
    }
    if name != class_name {
        return Err(format!(
            "constructor name `{name}` does not match runtimeclass `{class_name}`"
        ));
    }
    Ok(Ctor {
        attrs,
        params,
        protected,
    })
}

fn lower_method(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Member, String> {
    let mut overridable = false;
    let mut protected = false;
    let mut is_static = false;
    let mut ret = None;
    let mut name = String::new();
    let mut params = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::overridable_kw => overridable = true,
            Rule::protected_kw => protected = true,
            Rule::static_kw => is_static = true,
            Rule::return_type => ret = Some(lower_return_type(inner)?),
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::params => params = lower_params(inner)?,
            _ => {}
        }
    }
    Ok(Member::Method {
        attrs,
        name,
        ret: ret.ok_or_else(|| "method has no return type".to_string())?,
        params,
        is_static,
        protected,
        overridable,
    })
}

fn lower_property(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Member, String> {
    let mut overridable = false;
    let mut is_static = false;
    let mut protected = false;
    let mut ty = None;
    let mut name = String::new();
    let mut get = false;
    let mut set = false;
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::overridable_kw => overridable = true,
            Rule::protected_kw => protected = true,
            Rule::static_kw => is_static = true,
            Rule::r#type => ty = Some(lower_type(inner)?),
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::accessor => {
                let accessor = inner.as_str();
                if accessor.starts_with("get") {
                    get = true;
                } else if accessor.starts_with("set") {
                    set = true;
                }
            }
            _ => {}
        }
    }
    Ok(Member::Property {
        attrs,
        name,
        ty: ty.ok_or_else(|| "property has no type".to_string())?,
        get,
        set,
        is_static,
        protected,
        overridable,
    })
}

fn lower_event(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Member, String> {
    let mut is_static = false;
    let mut ty = None;
    let mut name = String::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::static_kw => is_static = true,
            Rule::r#type => ty = Some(lower_type(inner)?),
            Rule::identifier => name = inner.as_str().to_string(),
            _ => {}
        }
    }
    Ok(Member::Event {
        attrs,
        name,
        ty: ty.ok_or_else(|| "event has no type".to_string())?,
        is_static,
    })
}

/// Field-style member: a read-write property, with `protected` accessors when marked.
fn lower_class_field(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Vec<Member>, String> {
    let mut is_static = false;
    let mut protected = false;
    let mut ty = None;
    let mut names = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::protected_kw => protected = true,
            Rule::static_kw => is_static = true,
            Rule::r#type => ty = Some(lower_type(inner)?),
            Rule::identifier => names.push(inner.as_str().to_string()),
            _ => {}
        }
    }
    let ty = ty.ok_or_else(|| "field has no type".to_string())?;
    Ok(names
        .into_iter()
        .map(|name| Member::Property {
            attrs: attrs.clone(),
            name,
            ty: ty.clone(),
            get: true,
            set: true,
            is_static,
            protected,
            overridable: false,
        })
        .collect())
}

fn lower_interface(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Interface, String> {
    let mut name = String::new();
    let mut extends = Vec::new();
    let mut requires = Vec::new();
    let mut members = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::extends_list => extends = lower_extends(inner)?,
            Rule::type_list => requires = lower_type_list(inner)?,
            Rule::interface_member => {
                let mut member_attrs = Vec::new();
                for member_inner in inner.into_inner() {
                    match member_inner.as_rule() {
                        Rule::attributes => member_attrs = lower_attributes(member_inner)?,
                        Rule::method_decl => members.push(lower_method(
                            member_inner,
                            std::mem::take(&mut member_attrs),
                        )?),
                        Rule::property_decl => members.push(lower_property(
                            member_inner,
                            std::mem::take(&mut member_attrs),
                        )?),
                        Rule::event_decl => members.push(lower_event(
                            member_inner,
                            std::mem::take(&mut member_attrs),
                        )?),
                        Rule::class_field_decl => members.extend(lower_class_field(
                            member_inner,
                            std::mem::take(&mut member_attrs),
                        )?),
                        other => return Err(format!("unexpected interface member {other:?}")),
                    }
                }
            }
            Rule::requires_kw | Rule::interface_kw => {}
            _ => {}
        }
    }
    Ok(Interface {
        name,
        attrs,
        extends,
        requires,
        members,
    })
}

fn lower_type_list(pair: Pair<Rule>) -> Result<Vec<Extends>, String> {
    pair.into_inner()
        .map(|inner| {
            Ok(Extends {
                ty: lower_type(inner)?,
                attrs: Vec::new(),
            })
        })
        .collect()
}

fn lower_delegate(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Delegate, String> {
    let mut ret = None;
    let mut name = String::new();
    let mut params = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::return_type => ret = Some(lower_return_type(inner)?),
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::params => params = lower_params(inner)?,
            _ => {}
        }
    }
    Ok(Delegate {
        name,
        ret: ret.ok_or_else(|| "delegate has no return type".to_string())?,
        params,
        attrs,
    })
}

fn lower_enum(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Enum, String> {
    let mut name = String::new();
    let mut values = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::enum_values => values = lower_enum_values(inner)?,
            _ => {}
        }
    }
    Ok(Enum {
        name,
        attrs,
        values,
    })
}

fn lower_enum_values(pair: Pair<Rule>) -> Result<Vec<EnumValue>, String> {
    if pair.as_rule() == Rule::enum_block {
        let values = pair
            .into_inner()
            .find(|inner| inner.as_rule() == Rule::enum_values);
        return match values {
            Some(values) => lower_enum_values(values),
            None => Ok(Vec::new()),
        };
    }
    pair.into_inner()
        .filter(|inner| inner.as_rule() == Rule::enum_value)
        .map(lower_enum_value)
        .collect()
}

fn lower_enum_value(pair: Pair<Rule>) -> Result<EnumValue, String> {
    let mut attrs = Vec::new();
    let mut name = String::new();
    let mut value = None;
    let mut nested = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::attributes => attrs = lower_attributes(inner)?,
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::enum_block => nested = lower_enum_values(inner)?,
            Rule::enum_member => {
                let (member, explicit) = lower_enum_member(inner)?;
                name = member;
                value = explicit;
            }
            other => return Err(format!("unexpected enum value {other:?}")),
        }
    }
    Ok(EnumValue {
        name,
        value,
        attrs,
        nested,
    })
}

fn lower_enum_member(pair: Pair<Rule>) -> Result<(String, Option<i64>), String> {
    let mut name = String::new();
    let mut value = None;
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::number => value = Some(parse_i64(inner.as_str())?),
            _ => {}
        }
    }
    Ok((name, value))
}

fn lower_struct(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Struct, String> {
    let mut name = String::new();
    let mut fields = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::identifier => name = inner.as_str().to_string(),
            Rule::struct_field => {
                let mut field_attrs = Vec::new();
                for field_inner in inner.into_inner() {
                    match field_inner.as_rule() {
                        Rule::attributes => field_attrs = lower_attributes(field_inner)?,
                        Rule::field_decl => fields.extend(lower_struct_field(
                            field_inner,
                            std::mem::take(&mut field_attrs),
                        )?),
                        other => return Err(format!("unexpected struct field {other:?}")),
                    }
                }
            }
            _ => {}
        }
    }
    Ok(Struct {
        name,
        attrs,
        fields,
    })
}

fn lower_struct_field(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Vec<Field>, String> {
    let mut is_static = false;
    let mut ty = None;
    let mut names = Vec::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::static_kw => is_static = true,
            Rule::r#type => ty = Some(lower_type(inner)?),
            Rule::identifier => names.push(inner.as_str().to_string()),
            _ => {}
        }
    }
    let ty = ty.ok_or_else(|| "struct field has no type".to_string())?;
    Ok(names
        .into_iter()
        .map(|name| Field {
            name,
            ty: ty.clone(),
            attrs: attrs.clone(),
            is_static,
        })
        .collect())
}

fn lower_typedef(pair: Pair<Rule>, attrs: Vec<Attribute>) -> Result<Typedef, String> {
    let mut ty = None;
    let mut name = String::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::r#type => ty = Some(lower_type(inner)?),
            Rule::identifier => name = inner.as_str().to_string(),
            _ => {}
        }
    }
    Ok(Typedef {
        name,
        ty: ty.ok_or_else(|| "typedef has no type".to_string())?,
        attrs,
    })
}

fn lower_return_type(pair: Pair<Rule>) -> Result<TypeSpec, String> {
    let inner = pair
        .into_inner()
        .next()
        .ok_or_else(|| "return type is empty".to_string())?;
    match inner.as_rule() {
        Rule::void_kw => Ok(TypeSpec {
            name: "void".to_string(),
            generics: Vec::new(),
            array: false,
        }),
        Rule::r#type => lower_type(inner),
        other => Err(format!("unexpected return type {other:?}")),
    }
}

fn lower_params(pair: Pair<Rule>) -> Result<Vec<Param>, String> {
    pair.into_inner()
        .filter(|inner| inner.as_rule() == Rule::param)
        .map(lower_param)
        .collect()
}

fn lower_param(pair: Pair<Rule>) -> Result<Param, String> {
    let mut attrs = Vec::new();
    let mut out = false;
    let mut is_ref = false;
    let mut ty = None;
    let mut name = String::new();
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::attributes => attrs = lower_attributes(inner)?,
            Rule::out_kw => out = true,
            Rule::ref_kw => is_ref = true,
            Rule::r#type => ty = Some(lower_type(inner)?),
            Rule::identifier => name = inner.as_str().to_string(),
            other => return Err(format!("unexpected parameter rule {other:?}")),
        }
    }
    Ok(Param {
        name,
        ty: ty.ok_or_else(|| "parameter has no type".to_string())?,
        out,
        is_ref,
        attrs,
    })
}

fn lower_type(pair: Pair<Rule>) -> Result<TypeSpec, String> {
    let mut name = String::new();
    let mut generics = Vec::new();
    let mut array = false;
    for inner in pair.into_inner() {
        match inner.as_rule() {
            Rule::type_path => name = inner.as_str().to_string(),
            Rule::r#type => generics.push(lower_type(inner)?),
            Rule::array_spec => array = true,
            other => return Err(format!("unexpected type rule {other:?}")),
        }
    }
    Ok(TypeSpec {
        name,
        generics,
        array,
    })
}

fn lower_attributes(pair: Pair<Rule>) -> Result<Vec<Attribute>, String> {
    // One bracket can hold several comma-separated attributes:
    // `[uuid("…"), contract(MyContract, 1.0)]`.
    let mut attrs = Vec::new();
    for bracket in pair.into_inner() {
        if bracket.as_rule() != Rule::attribute {
            continue;
        }
        for applied in bracket.into_inner() {
            if applied.as_rule() == Rule::applied_attribute {
                attrs.push(lower_applied_attribute(applied)?);
            }
        }
    }
    Ok(attrs)
}

fn lower_applied_attribute(applied: Pair<Rule>) -> Result<Attribute, String> {
    let name = applied
        .clone()
        .into_inner()
        .find(|inner| inner.as_rule() == Rule::path)
        .ok_or_else(|| "attribute has no name".to_string())?
        .as_str()
        .to_string();
    let mut positional = Vec::new();
    let mut named = Vec::new();
    for arg in applied.into_inner() {
        if arg.as_rule() != Rule::attr_arg {
            continue;
        }
        let value = arg
            .into_inner()
            .next()
            .ok_or_else(|| "empty attribute argument".to_string())?;
        match value.as_rule() {
            Rule::named_arg => {
                let mut named_inner = value.into_inner();
                let key = expect_rule(&mut named_inner, Rule::identifier, "attribute field")?
                    .as_str()
                    .to_string();
                let value = named_inner
                    .next()
                    .ok_or_else(|| "named attribute argument has no value".to_string())?;
                named.push((key, lower_attr_value(value)?));
            }
            Rule::attr_value => positional.push(lower_attr_value(value)?),
            other => return Err(format!("unexpected attribute argument {other:?}")),
        }
    }
    Ok(Attribute {
        name,
        positional,
        named,
    })
}

fn lower_attr_value(pair: Pair<Rule>) -> Result<AttrArg, String> {
    let inner = pair
        .into_inner()
        .next()
        .ok_or_else(|| "empty attribute value".to_string())?;
    match inner.as_rule() {
        Rule::boolean => Ok(AttrArg::Bool(inner.as_str() == "true")),
        Rule::string => Ok(AttrArg::Str(unescape(inner.as_str()))),
        Rule::guid_literal => Ok(AttrArg::Guid(inner.as_str().to_string())),
        Rule::number => {
            let text = inner.as_str();
            if text.contains('.') {
                Ok(AttrArg::Float(
                    text.parse()
                        .map_err(|_| format!("invalid float `{text}`"))?,
                ))
            } else {
                Ok(AttrArg::Num(parse_i64(text)?))
            }
        }
        Rule::r#type => Ok(AttrArg::Path(lower_type(inner)?)),
        other => Err(format!("unexpected attribute value {other:?}")),
    }
}

fn identifier_from(pair: Pair<Rule>) -> Result<String, String> {
    pair.into_inner()
        .find(|inner| inner.as_rule() == Rule::identifier)
        .map(|inner| inner.as_str().to_string())
        .ok_or_else(|| "missing identifier".to_string())
}

fn expect_rule<'a>(
    pairs: &mut impl Iterator<Item = Pair<'a, Rule>>,
    rule: Rule,
    what: &str,
) -> Result<Pair<'a, Rule>, String> {
    pairs
        .find(|pair| pair.as_rule() == rule)
        .ok_or_else(|| format!("missing {what}"))
}

fn parse_i64(text: &str) -> Result<i64, String> {
    let (negative, text) = match text.strip_prefix('-') {
        Some(text) => (true, text),
        None => (false, text),
    };
    let value = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16)
    } else {
        text.parse::<i64>()
    }
    .map_err(|_| format!("invalid integer `{text}`"))?;
    Ok(if negative { -value } else { value })
}

fn unescape(text: &str) -> String {
    // The grammar keeps the quotes; strings are simple, but accept the usual escapes.
    let text = text
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(match next {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    '\\' => '\\',
                    '"' => '"',
                    other => other,
                });
            }
        } else {
            out.push(c);
        }
    }
    out
}
