//! Interface GUID derivation, following the MIDLRT algorithm.
//!
//! MIDLRT creates a deterministic RFC 4122 UUIDv5 (SHA-1) for an interface or delegate
//! from a fixed namespace GUID and the interface's **ABI** signature string:
//!
//! ```text
//! Namespace.IName:HRESULT Method(Int32,Namespace.Other**);
//! ```
//!
//! The signature is ABI-shaped, not the projected signature stored in metadata:
//!
//! * every method has an `HRESULT` prefix;
//! * a non-void return value becomes the last `[out, retval]` pointer parameter;
//! * runtime classes, interfaces, delegates and `Object` have one inherent pointer
//!   level (they denote an interface pointer in the ABI), so a class return is `T**`;
//! * `String` is `String` for an input and `String*` for an output/return;
//! * an array parameter expands to a `UInt32` length plus a pointer to element data;
//! * generic instantiations use the ``Name`N<Arg, Arg>`` spelling.
//!
//! The expected strings and GUIDs are checked against metadata produced by `midlrt.exe`
//! in the crate's `tests/guid.rs` regression tests.

use windows_metadata as metadata;
use windows_metadata::writer;

/// A GUID split into the four fields used by `GuidAttribute`.
pub type GuidValue = (u32, u16, u16, [u8; 8]);

const MIDLRT_NAMESPACE: [u8; 16] = [
    0xe7, 0x2a, 0x13, 0x4c, 0xba, 0xf7, 0x4d, 0xd3, 0xb5, 0x42, 0x77, 0x84, 0x8e, 0x87, 0xb1, 0x38,
];

/// A method as it participates in GUID derivation: projected parameter types plus the
/// per-parameter `[out]` flag, and the projected return type.
pub type GuidMethod<'a> = (
    &'a str,
    &'a [metadata::Type],
    &'a [bool],
    &'a metadata::Type,
);

/// A WinRT method for MIDLRT's ABI-shaped interface string.
pub type WinrtMethod<'a> = (
    &'a str,
    &'a [metadata::Type],
    &'a [bool],
    &'a metadata::Type,
    bool,
);

pub fn derive(
    output: &mut writer::File,
    target: writer::HasAttribute,
    namespace: &str,
    name: &str,
    methods: &[WinrtMethod<'_>],
) {
    derive_with_source(output, target, namespace, name, methods, None);
}

pub fn derive_with_source(
    output: &mut writer::File,
    target: writer::HasAttribute,
    namespace: &str,
    name: &str,
    methods: &[WinrtMethod<'_>],
    source_file: Option<&str>,
) {
    let interface_string =
        winrt_interface_string_with_source(namespace, name, methods, source_file);
    let (data1, data2, data3, data4) = guid_from_interface_string(&interface_string);
    emit(output, target, data1, data2, data3, data4);
}

pub fn winrt_interface_string(namespace: &str, name: &str, methods: &[WinrtMethod<'_>]) -> String {
    winrt_interface_string_with_source(namespace, name, methods, None)
}

fn midl_guid_type_name(source_file: &str) -> String {
    let mut ident = String::new();
    for byte in source_file.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'_' {
            ident.push(byte as char);
        } else {
            ident.push_str(&format!("{byte:02X}"));
        }
    }
    format!("__MIDL___MIDL_itf_{ident}_0002_0000_0001")
}

fn is_system_guid(ty: &metadata::Type) -> bool {
    matches!(
        ty,
        metadata::Type::ValueName(tn)
            if tn.namespace == "System" && tn.name == "Guid" && tn.generics.is_empty()
    )
}

pub fn winrt_interface_string_with_source(
    namespace: &str,
    name: &str,
    methods: &[WinrtMethod<'_>],
    source_file: Option<&str>,
) -> String {
    let mut result = format!("{namespace}.{name}:");
    for &(method_name, params, out_flags, return_type, event_remove) in methods {
        let mut types = Vec::new();
        if event_remove {
            types.push("EventRegistrationToken".to_string());
        } else {
            for (index, ty) in params.iter().enumerate() {
                let output = out_flags.get(index).copied().unwrap_or(false);
                if !output && is_system_guid(ty) {
                    if let Some(source_file) = source_file {
                        types.push(midl_guid_type_name(source_file));
                    } else {
                        types.push("Guid".to_string());
                    }
                } else {
                    winrt_parameter(&mut types, ty, output);
                }
            }
            if *return_type != metadata::Type::Void {
                winrt_parameter(&mut types, return_type, true);
            }
        }
        result.push_str(&format!("HRESULT {method_name}({});", types.join(",")));
    }
    result
}

fn winrt_parameter(types: &mut Vec<String>, ty: &metadata::Type, output: bool) {
    match ty {
        metadata::Type::RefMut(inner) | metadata::Type::RefConst(inner) => {
            types.push(winrt_abi_type(inner, 1));
        }
        metadata::Type::Array(inner) => {
            types.push(if output { "UInt32*" } else { "UInt32" }.to_string());
            types.push(winrt_abi_type(inner, if output { 2 } else { 1 }));
        }
        _ => types.push(winrt_abi_type(ty, usize::from(output))),
    }
}

fn winrt_abi_type(ty: &metadata::Type, extra: usize) -> String {
    use metadata::Type;
    let stars = |count: usize| "*".repeat(count);
    match ty {
        Type::Void => String::new(),
        Type::Object => format!("Object{}", stars(1 + extra)),
        Type::ClassName(_) => format!("{}{}", winrt_type_name(ty), stars(1 + extra)),
        Type::Generic(name, _) => format!("{name}{}", stars(extra)),
        Type::ValueName(_) => format!("{}{}", winrt_type_name(ty), stars(extra)),
        Type::RefMut(inner) => winrt_abi_type(inner, 1 + extra),
        Type::RefConst(inner) => winrt_abi_type(inner, 1 + extra),
        Type::PtrMut(inner, depth) => winrt_abi_type(inner, depth + extra),
        Type::PtrConst(_, depth) => {
            format!("{}{}", winrt_type_name(ty), "&".repeat(depth + extra))
        }
        Type::Ptr64(inner, _) => winrt_abi_type(inner, 1 + extra),
        Type::Array(inner) => format!("UInt32,{}", winrt_abi_type(inner, 1 + extra)),
        Type::ArrayFixed(inner, count) => {
            format!("ArrayFixed({},{count},{extra})", winrt_type_name(inner))
        }
        _ => format!("{}{}", winrt_type_name(ty), stars(extra)),
    }
}

fn winrt_type_name(ty: &metadata::Type) -> String {
    use metadata::Type;
    match ty {
        Type::Bool => "Boolean".to_string(),
        Type::Char => "Char16".to_string(),
        Type::I8 => "Int8".to_string(),
        Type::U8 => "UInt8".to_string(),
        Type::I16 => "Int16".to_string(),
        Type::U16 => "UInt16".to_string(),
        Type::I32 => "Int32".to_string(),
        Type::U32 => "UInt32".to_string(),
        Type::I64 => "Int64".to_string(),
        Type::U64 => "UInt64".to_string(),
        Type::F32 => "Single".to_string(),
        Type::F64 => "Double".to_string(),
        Type::ISize => "IntPtr".to_string(),
        Type::USize => "UIntPtr".to_string(),
        Type::String => "String".to_string(),
        Type::Object => "Object".to_string(),
        Type::Generic(name, _) => name.clone(),
        Type::ClassName(name) | Type::ValueName(name) => {
            if name.generics.is_empty() && name.namespace == "System" && name.name == "Guid" {
                return "Guid".to_string();
            }
            let mut result = format!("{}.{}", name.namespace, name.name);
            if !name.generics.is_empty() {
                result = format!(
                    "{}.{}`{}",
                    name.namespace,
                    metadata::trim_tick(&name.name),
                    name.generics.len()
                );
                let args: Vec<String> = name.generics.iter().map(winrt_type_name).collect();
                result.push_str(&format!("<{}>", args.join(", ")));
            }
            result
        }
        Type::PtrMut(inner, depth) => {
            format!("{}{}", winrt_type_name(inner), "*".repeat(*depth))
        }
        Type::PtrConst(inner, depth) => {
            format!("{}{}", winrt_type_name(inner), "&".repeat(*depth))
        }
        Type::Ptr64(inner, _) => format!("{}*", winrt_type_name(inner)),
        Type::RefMut(inner) => format!("{}*", winrt_type_name(inner)),
        Type::RefConst(inner) => format!("{}&", winrt_type_name(inner)),
        Type::Array(inner) => format!("Array({})", winrt_type_name(inner)),
        Type::ArrayFixed(inner, count) => {
            format!("ArrayFixed({},{count})", winrt_type_name(inner))
        }
        Type::FnPtr(_) => "Void".to_string(),
        Type::Void => String::new(),
    }
}

pub fn guid_from_interface_string(interface_string: &str) -> GuidValue {
    let hash = sha1(&MIDLRT_NAMESPACE, interface_string.as_bytes());
    let data1 = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    let data2 = u16::from_be_bytes([hash[4], hash[5]]);
    let data3 = (u16::from_be_bytes([hash[6], hash[7]]) & 0x0fff) | 0x5000;
    let data4 = [
        (hash[8] & 0x3f) | 0x80,
        hash[9],
        hash[10],
        hash[11],
        hash[12],
        hash[13],
        hash[14],
        hash[15],
    ];
    (data1, data2, data3, data4)
}

pub fn build_interface_string(namespace: &str, name: &str, methods: &[GuidMethod<'_>]) -> String {
    let mut s = String::new();
    s.push_str(namespace);
    s.push('.');
    s.push_str(name);
    s.push(':');

    for (method_name, param_types, out_params, return_type) in methods {
        s.push_str("HRESULT ");
        s.push_str(method_name);
        s.push('(');

        let mut first = true;
        for (index, ty) in param_types.iter().enumerate() {
            if !first {
                s.push(',');
            }
            first = false;
            push_param(&mut s, ty, out_params.get(index).copied().unwrap_or(false));
        }
        if !matches!(return_type, metadata::Type::Void) {
            if !first {
                s.push(',');
            }
            push_return(&mut s, return_type);
        }

        s.push_str(");");
    }

    s
}

fn push_param(s: &mut String, ty: &metadata::Type, out: bool) {
    if let metadata::Type::Array(inner) = ty {
        s.push_str(if out { "UInt32*," } else { "UInt32," });
        s.push_str(&abi_type_extra(inner, if out { 2 } else { 1 }));
    } else {
        s.push_str(&abi_type_extra(ty, usize::from(out)));
    }
}

fn push_return(s: &mut String, ty: &metadata::Type) {
    if let metadata::Type::Array(inner) = ty {
        s.push_str("UInt32*,");
        s.push_str(&abi_type_extra(inner, 2));
    } else {
        s.push_str(&abi_type_extra(ty, 1));
    }
}

/// Encodes a projected metadata type as its MIDLRT ABI type, adding `extra` pointer
/// levels for an out parameter or return value.
fn abi_type_extra(ty: &metadata::Type, extra: usize) -> String {
    use metadata::Type;
    let stars = |count: usize| "*".repeat(count);
    match ty {
        Type::Void => String::new(),
        Type::Bool => format!("Boolean{}", stars(extra)),
        Type::Char => format!("Char16{}", stars(extra)),
        Type::I8 => format!("Int8{}", stars(extra)),
        Type::U8 => format!("UInt8{}", stars(extra)),
        Type::I16 => format!("Int16{}", stars(extra)),
        Type::U16 => format!("UInt16{}", stars(extra)),
        Type::I32 => format!("Int32{}", stars(extra)),
        Type::U32 => format!("UInt32{}", stars(extra)),
        Type::I64 => format!("Int64{}", stars(extra)),
        Type::U64 => format!("UInt64{}", stars(extra)),
        Type::F32 => format!("Single{}", stars(extra)),
        Type::F64 => format!("Double{}", stars(extra)),
        Type::ISize => format!("IntPtr{}", stars(extra)),
        Type::USize => format!("UIntPtr{}", stars(extra)),
        Type::String => format!("String{}", stars(extra)),
        // IInspectable is already an interface pointer in the ABI.
        Type::Object => format!("Object{}", stars(1 + extra)),
        Type::Generic(name, _) => format!("{name}{}", stars(extra)),
        // Interfaces, runtime classes and delegates are interface pointers in the ABI.
        Type::ClassName(tn) => format!("{}{}", type_name(tn), stars(1 + extra)),
        // Structs and enums are values.
        Type::ValueName(tn) => format!("{}{}", type_name(tn), stars(extra)),
        Type::PtrMut(inner, depth) => abi_type_extra(inner, depth + extra),
        Type::Ptr64(inner, _) => abi_type_extra(inner, 1 + extra),
        Type::FnPtr(_) => panic!("function pointer types are not supported by the WinRT ABI"),
        Type::PtrConst(inner, depth) => {
            format!("{}{}", type_argument(inner), "&".repeat(depth + extra))
        }
        Type::RefMut(inner) => abi_type_extra(inner, 1 + extra),
        Type::RefConst(inner) => {
            format!("{}{}", type_argument(inner), "&".repeat(1 + extra))
        }
        // Arrays are expanded by `push_param`/`push_return`; this form is only reachable
        // for an invalid nested array type.
        Type::Array(inner) => format!("UInt32,{}", abi_type_extra(inner, 1 + extra)),
        Type::ArrayFixed(inner, count) => {
            format!("ArrayFixed({},{},{extra})", type_argument(inner), count)
        }
    }
}

/// Type spelling used inside generic arguments. Unlike `abi_type_extra`, this adds no
/// inherent interface-pointer level: `IVector<Object>` contains the type name `Object`.
fn type_argument(ty: &metadata::Type) -> String {
    use metadata::Type;
    match ty {
        Type::Void => String::new(),
        Type::Bool => "Boolean".to_string(),
        Type::Char => "Char16".to_string(),
        Type::I8 => "Int8".to_string(),
        Type::U8 => "UInt8".to_string(),
        Type::I16 => "Int16".to_string(),
        Type::U16 => "UInt16".to_string(),
        Type::I32 => "Int32".to_string(),
        Type::U32 => "UInt32".to_string(),
        Type::I64 => "Int64".to_string(),
        Type::U64 => "UInt64".to_string(),
        Type::F32 => "Single".to_string(),
        Type::F64 => "Double".to_string(),
        Type::ISize => "IntPtr".to_string(),
        Type::USize => "UIntPtr".to_string(),
        Type::String => "String".to_string(),
        Type::Object => "Object".to_string(),
        Type::Generic(name, _) => name.clone(),
        Type::ClassName(tn) | Type::ValueName(tn) => type_name(tn),
        Type::PtrMut(inner, depth) => {
            format!("{}{}", type_argument(inner), "*".repeat(*depth))
        }
        Type::Ptr64(inner, _) => format!("{}*", type_argument(inner)),
        Type::FnPtr(_) => panic!("function pointer types are not supported in generic arguments"),
        Type::PtrConst(inner, depth) => {
            format!("{}{}", type_argument(inner), "&".repeat(*depth))
        }
        Type::RefMut(inner) => format!("{}*", type_argument(inner)),
        Type::RefConst(inner) => format!("{}&", type_argument(inner)),
        Type::Array(inner) => format!("Array({})", type_argument(inner)),
        Type::ArrayFixed(inner, count) => {
            format!("ArrayFixed({},{count})", type_argument(inner))
        }
    }
}

fn type_name(tn: &metadata::TypeName) -> String {
    if tn.generics.is_empty() {
        if tn.namespace == "System" && tn.name == "Guid" {
            return "Guid".to_string();
        }
        format!("{}.{}", tn.namespace, tn.name)
    } else {
        let args: Vec<String> = tn.generics.iter().map(type_argument).collect();
        format!(
            "{}.{}`{}<{}>",
            tn.namespace,
            metadata::trim_tick(&tn.name),
            tn.generics.len(),
            args.join(", ")
        )
    }
}

pub fn emit(
    output: &mut writer::File,
    target: writer::HasAttribute,
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
) {
    let typeref = output.TypeRef("Windows.Foundation.Metadata", "GuidAttribute");
    let signature = metadata::Signature {
        flags: metadata::MethodCallAttributes::HASTHIS,
        return_type: metadata::Type::Void,
        types: vec![
            metadata::Type::U32,
            metadata::Type::U16,
            metadata::Type::U16,
            metadata::Type::U8,
            metadata::Type::U8,
            metadata::Type::U8,
            metadata::Type::U8,
            metadata::Type::U8,
            metadata::Type::U8,
            metadata::Type::U8,
            metadata::Type::U8,
        ],
    };
    let ctor = output.MemberRef(
        ".ctor",
        &signature,
        writer::MemberRefParent::TypeRef(typeref),
    );

    let val = |v: metadata::Value| (String::new(), v);
    output.Attribute(
        target,
        writer::AttributeType::MemberRef(ctor),
        &[
            val(metadata::Value::U32(data1)),
            val(metadata::Value::U16(data2)),
            val(metadata::Value::U16(data3)),
            val(metadata::Value::U8(data4[0])),
            val(metadata::Value::U8(data4[1])),
            val(metadata::Value::U8(data4[2])),
            val(metadata::Value::U8(data4[3])),
            val(metadata::Value::U8(data4[4])),
            val(metadata::Value::U8(data4[5])),
            val(metadata::Value::U8(data4[6])),
            val(metadata::Value::U8(data4[7])),
        ],
    );
}

fn sha1(prefix: &[u8; 16], name: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let total_len = prefix.len() + name.len();
    let bit_len = (total_len as u64) * 8;
    let padded_len = {
        let raw = total_len + 1 + 8;
        (raw + 63) & !63
    };
    let mut msg = vec![0u8; padded_len];
    msg[..prefix.len()].copy_from_slice(prefix);
    msg[prefix.len()..prefix.len() + name.len()].copy_from_slice(name);
    msg[total_len] = 0x80;
    msg[padded_len - 8..].copy_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in w[..16].iter_mut().enumerate() {
            *word = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k): (u32, u32) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut result = [0u8; 20];
    for (i, &word) in h.iter().enumerate() {
        result[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    result
}
