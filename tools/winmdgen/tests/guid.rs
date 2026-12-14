//! Regression tests for the MIDLRT interface GUID algorithm.
//!
//! The expected strings and GUIDs come from metadata produced by `midlrt.exe` in the
//! windows-rs test components (`composable`, `constructors`) and from windows-rs'
//! `ICompareWithMidl` MIdlrt comparison test.

use windows_metadata::{Type, TypeName};

use winmdgen::guid;

fn class(namespace: &str, name: &str) -> Type {
    Type::ClassName(TypeName::named(namespace, name))
}

fn value(namespace: &str, name: &str) -> Type {
    Type::ValueName(TypeName::named(namespace, name))
}

fn interface_string(
    namespace: &str,
    name: &str,
    methods: &[(&str, Vec<Type>, Vec<bool>, Type)],
) -> String {
    let methods: Vec<guid::GuidMethod<'_>> = methods
        .iter()
        .map(|(name, params, outs, ret)| (*name, params.as_slice(), outs.as_slice(), ret))
        .collect();
    guid::build_interface_string(namespace, name, &methods)
}

fn check(
    namespace: &str,
    name: &str,
    methods: &[(&str, Vec<Type>, Vec<bool>, Type)],
    expected: &str,
) {
    let string = interface_string(namespace, name, methods);
    let (data1, data2, data3, data4) = guid::guid_from_interface_string(&string);
    let actual = format!(
        "{data1:08x}-{data2:04x}-{data3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        data4[0], data4[1], data4[2], data4[3], data4[4], data4[5], data4[6], data4[7]
    );
    assert_eq!(
        actual, expected,
        "{namespace}.{name} GUID mismatch for ABI string {string:?}"
    );
}

#[test]
fn matches_midlrt_empty_interface() {
    check(
        "test_composable",
        "IContainerVisualFactory",
        &[],
        "558b6180-1a65-5f01-8be2-2cc0b2034c0e",
    );
    check(
        "test_composable",
        "IVisualFactory",
        &[],
        "1974545d-259f-553c-8ea0-e505f897df81",
    );
}

#[test]
fn matches_midlrt_property_getters() {
    check(
        "test_composable",
        "IContainerVisual",
        &[("get_Children", vec![], vec![], Type::I32)],
        "b8accc46-3ff7-5a24-8247-f5a52e1f5a8d",
    );
    check(
        "test_composable",
        "ISpriteVisual",
        &[("get_Brush", vec![], vec![], Type::I32)],
        "25f23ebe-4cd3-5349-b16d-d88c4d852ea1",
    );
    check(
        "test_constructors",
        "IActivatable",
        &[("get_Property", vec![], vec![], Type::I32)],
        "e566522b-9c26-582b-950d-177b05d36efd",
    );
}

#[test]
fn matches_midlrt_class_returns() {
    check(
        "test_composable",
        "IVisual",
        &[(
            "get_Compositor",
            vec![],
            vec![],
            class("test_composable", "Compositor"),
        )],
        "ce89606a-5b03-5861-af26-9dced3aab7e6",
    );
    check(
        "test_composable",
        "ICompositor",
        &[
            (
                "CreateSpriteVisual",
                vec![Type::I32],
                vec![false],
                class("test_composable", "SpriteVisual"),
            ),
            (
                "CreateContainerVisual",
                vec![Type::I32],
                vec![false],
                class("test_composable", "ContainerVisual"),
            ),
        ],
        "ac7b49b8-e092-52ad-8456-48696a5a258e",
    );
    check(
        "test_constructors",
        "IActivatableFactory",
        &[(
            "WithValue",
            vec![Type::I32],
            vec![false],
            class("test_constructors", "Activatable"),
        )],
        "afc5aee9-aa78-5da6-85a2-69e67b45c620",
    );
}

#[test]
fn matches_midlrt_primitive_and_string_cases() {
    // windows-rs guid-derive integration test, compared against midlrt.exe.
    check(
        "Test",
        "IEmpty",
        &[],
        "93f72119-d661-5bef-a41c-d6bf160de60a",
    );
    check(
        "Test",
        "ISimple",
        &[("get_Value", vec![], vec![], Type::I32)],
        "edb47bff-51f8-5d11-8cee-758fd914e40a",
    );
    check(
        "Test",
        "IWithParam",
        &[(
            "Add",
            vec![Type::I32, Type::I32],
            vec![false, false],
            Type::I32,
        )],
        "f973f502-0793-56e3-ab53-1fd25ec517d0",
    );
    check(
        "Test",
        "IWithString",
        &[("get_Name", vec![], vec![], Type::String)],
        "fd7b1ce0-5024-52b3-9551-75e3ba22f958",
    );
    check(
        "Test",
        "IHandler",
        &[("Invoke", vec![Type::I32], vec![false], Type::U32)],
        "0121059b-6e73-5866-878e-2bc9151d46bc",
    );
}

#[test]
fn matches_midlrt_interface_params_and_out_params() {
    // crates/tests/winrt/ref_params in windows-rs, compiled by midlrt.exe.
    check(
        "Test",
        "ITest",
        &[
            (
                "Input",
                vec![class("Test", "ITest")],
                vec![false],
                Type::I32,
            ),
            (
                "Output",
                vec![Type::I32, class("Test", "ITest")],
                vec![false, true],
                Type::Void,
            ),
            ("get_Current", vec![], vec![], Type::I32),
            ("put_Current", vec![Type::I32], vec![false], Type::Void),
        ],
        "aa1cc4e9-4780-5808-b172-2ef6449e2ba4",
    );
}

#[test]
fn matches_midlrt_array_and_object_case() {
    // Sample.ICompareWithMidl from windows-rs' guid-derive test, whose expected GUID was
    // produced by midlrt.exe. Arrays expand to a UInt32 length and a pointer to elements;
    // Object is already an interface pointer.
    let interface_string = concat!(
        "Sample.ICompareWithMidl:",
        "HRESULT Bool(Boolean,UInt32,Boolean*,Boolean*);",
        "HRESULT U8(UInt8,UInt32,UInt8*,UInt8*);",
        "HRESULT I16(Int16,UInt32,Int16*,Int16*);",
        "HRESULT U16(UInt16,UInt32,UInt16*,UInt16*);",
        "HRESULT I32(Int32,UInt32,Int32*,Int32*);",
        "HRESULT U32(UInt32,UInt32,UInt32*,UInt32*);",
        "HRESULT I64(Int64,UInt32,Int64*,Int64*);",
        "HRESULT U64(UInt64,UInt32,UInt64*,UInt64*);",
        "HRESULT F32(Single,UInt32,Single*,Single*);",
        "HRESULT F64(Double,UInt32,Double*,Double*);",
        "HRESULT String(String,UInt32,String*,String*);",
        "HRESULT Object(Object*,UInt32,Object**,Object**);",
    );
    let (data1, data2, data3, data4) = winmdgen::guid::guid_from_interface_string(interface_string);
    let actual = format!(
        "{data1:08x}-{data2:04x}-{data3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        data4[0], data4[1], data4[2], data4[3], data4[4], data4[5], data4[6], data4[7]
    );
    assert_eq!(actual, "382ceef6-493d-5722-9320-2d701e7a5021");
}

#[test]
fn builds_abi_shaped_signatures() {
    let cases = [
        (
            ("Test", "OutParam"),
            vec![("M", vec![Type::I32], vec![true], Type::Void)],
            "Test.OutParam:HRESULT M(Int32*);",
        ),
        (
            ("Test", "ClassParam"),
            vec![(
                "M",
                vec![class("Test", "Widget")],
                vec![false],
                Type::Void,
            )],
            "Test.ClassParam:HRESULT M(Test.Widget*);",
        ),
        (
            ("Test", "InArray"),
            vec![(
                "M",
                vec![Type::Array(Box::new(Type::I32))],
                vec![false],
                Type::Void,
            )],
            "Test.InArray:HRESULT M(UInt32,Int32*);",
        ),
        (
            ("Test", "OutArray"),
            vec![(
                "M",
                vec![Type::Array(Box::new(Type::I32))],
                vec![true],
                Type::Void,
            )],
            "Test.OutArray:HRESULT M(UInt32*,Int32**);",
        ),
        (
            ("Test", "ReturnArray"),
            vec![(
                "M",
                vec![],
                vec![],
                Type::Array(Box::new(Type::I32)),
            )],
            "Test.ReturnArray:HRESULT M(UInt32*,Int32**);",
        ),
        (
            ("Test", "StringAndObject"),
            vec![(
                "M",
                vec![Type::String, Type::Object],
                vec![false, false],
                Type::Object,
            )],
            "Test.StringAndObject:HRESULT M(String,Object*,Object**);",
        ),
        (
            ("Test", "ValueAndGeneric"),
            vec![(
                "M",
                vec![
                    value("Test", "Point"),
                    Type::ClassName(TypeName {
                        namespace: "Windows.Foundation".to_string(),
                        name: "IAsyncOperation".to_string(),
                        generics: vec![value("Test", "Point")],
                    }),
                ],
                vec![false, false],
                Type::Void,
            )],
            "Test.ValueAndGeneric:HRESULT M(Test.Point,Windows.Foundation.IAsyncOperation`1<Test.Point>*);",
        ),
        (
            ("Test", "MultiArgGeneric"),
            vec![(
                "M",
                vec![Type::ClassName(TypeName {
                    namespace: "Windows.Foundation.Collections".to_string(),
                    name: "IMap".to_string(),
                    generics: vec![Type::String, Type::I32],
                })],
                vec![false],
                Type::Void,
            )],
            "Test.MultiArgGeneric:HRESULT M(Windows.Foundation.Collections.IMap`2<String, Int32>*);",
        ),
    ];
    for ((namespace, name), methods, expected) in cases {
        let actual = interface_string(namespace, name, &methods);
        assert_eq!(actual, expected);
    }
}

#[test]
fn matches_midlrt_event_and_factory_guids() {
    let event_handler = Type::ClassName(TypeName {
        namespace: "Windows.Foundation".to_string(),
        name: "EventHandler`1".to_string(),
        generics: vec![Type::Object],
    });
    let token = value("Windows.Foundation", "EventRegistrationToken");
    let i32_type = Type::I32;
    let void = Type::Void;
    let put_params = [i32_type.clone()];
    let put_flags = [false];
    let add_params = [event_handler];
    let add_flags = [false];
    let none_params: [Type; 0] = [];
    let none_flags: [bool; 0] = [];
    let event_methods: Vec<winmdgen::guid::WinrtMethod<'_>> = vec![
        ("get_Value", &none_params, &none_flags, &i32_type, false),
        ("put_Value", &put_params, &put_flags, &void, false),
        ("add_Changed", &add_params, &add_flags, &token, false),
        ("remove_Changed", &none_params, &none_flags, &void, true),
    ];
    let event_string = winmdgen::guid::winrt_interface_string("GuidTest", "ITest", &event_methods);
    let (d1, d2, d3, d4) = winmdgen::guid::guid_from_interface_string(&event_string);
    assert_eq!(
        format!(
            "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]
        ),
        "2ae72069-36cb-5cea-89c9-c58b316fe10e",
        "{event_string}"
    );

    let color_source = class("XamlToolkit.Labs.WinUI", "ColorSource");
    let factory_params = [Type::Object, Type::RefMut(Box::new(Type::Object))];
    let factory_flags = [false, true];
    let factory_methods: Vec<winmdgen::guid::WinrtMethod<'_>> = vec![(
        "CreateInstance",
        &factory_params,
        &factory_flags,
        &color_source,
        false,
    )];
    let factory_string = winmdgen::guid::winrt_interface_string(
        "XamlToolkit.Labs.WinUI",
        "IColorSourceFactory",
        &factory_methods,
    );
    let (d1, d2, d3, d4) = winmdgen::guid::guid_from_interface_string(&factory_string);
    assert_eq!(
        format!(
            "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]
        ),
        "d8f759d4-d944-5afe-b3ab-e8131f48565c",
        "{factory_string}"
    );
}

#[test]
fn matches_midlrt_guid_parameter_seed_naming() {
    let guid_type = value("System", "Guid");
    let params = [guid_type, Type::String];
    let out_flags = [false, false];
    let return_type = class("XamlToolkit.WinUI.Controls", "RichSuggestToken");
    let methods: Vec<winmdgen::guid::WinrtMethod<'_>> =
        vec![("CreateInstance", &params, &out_flags, &return_type, false)];
    let interface_string = winmdgen::guid::winrt_interface_string_with_source(
        "XamlToolkit.WinUI.Controls",
        "IRichSuggestTokenFactory",
        &methods,
        Some("RichSuggestToken.idl"),
    );
    let (d1, d2, d3, d4) = winmdgen::guid::guid_from_interface_string(&interface_string);
    assert_eq!(
        format!(
            "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]
        ),
        "6dd29af1-e210-5c19-997f-44df89c58cdf",
        "{interface_string}"
    );
}
