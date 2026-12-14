//! Emitter smoke tests that do not depend on an installed SDK: the generated metadata
//! is written from an IDL that only uses WinRT built-in types and is then read back with
//! windows-metadata.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use windows_metadata::reader::{File, HasAttributes, Index, TypeCategory};
use windows_metadata::{Type, Value};

fn temp_dir(name: &str) -> PathBuf {
    // Tests run in parallel; the nanosecond clock on Windows can return the same value
    // for two simultaneous calls, so include a process-wide counter as well.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "winmdgen-{name}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn guid_attribute(def: &windows_metadata::reader::TypeDef<'_>) -> String {
    let attribute = def
        .find_attribute("GuidAttribute")
        .expect("the type has a GuidAttribute");
    let mut data1 = None;
    let mut data2 = None;
    let mut data3 = None;
    let mut data4 = Vec::new();
    for (_, value) in attribute.value() {
        match value {
            Value::U32(value) => data1 = Some(value),
            Value::U16(value) => {
                if data2.is_none() {
                    data2 = Some(value);
                } else {
                    data3 = Some(value);
                }
            }
            Value::U8(value) => data4.push(value),
            _ => {}
        }
    }
    assert_eq!(data4.len(), 8, "GuidAttribute must carry eight Data4 bytes");
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        data1.expect("Data1"),
        data2.expect("Data2"),
        data3.expect("Data3"),
        data4[0],
        data4[1],
        data4[2],
        data4[3],
        data4[4],
        data4[5],
        data4[6],
        data4[7]
    )
}

fn generate(source: &str) -> Result<(PathBuf, PathBuf), String> {
    let dir = temp_dir("emit");
    let idl = dir.join("Test.idl");
    let winmd = dir.join("Test.winmd");
    std::fs::write(&idl, source).unwrap();
    winmdgen::generate(&idl, &winmd, &[]).map(|()| (dir, winmd))
}

#[test]
fn emits_classes_interfaces_enums_structs_and_delegates() {
    let source = r#"
        namespace Test
        {
            enum Color
            {
                Red,
                Green = 5,
                Blue,
            }

            struct Point
            {
                Int32 X;
                Int32 Y;
            }

            interface IWidget
            {
                Int32 GetValue();
                String Name { get; set; }
            }

            delegate void Changed(Int32 value);

            runtimeclass Widget
            {
                Widget();
                Widget(String name);
                String Name { get; set; }
                static Int32 Count { get; }
                event Changed OnChanged;
            }
        }
    "#;
    let (dir, winmd) = generate(source).unwrap_or_else(|error| panic!("{error}"));
    let index = Index::new(vec![File::read(&winmd).unwrap()]);

    let widget = index.get("Test", "Widget").next().expect("Widget");
    assert_eq!(widget.category(), TypeCategory::Class);
    let methods: Vec<String> = widget
        .methods()
        .map(|method| method.name().to_string())
        .collect();
    assert_eq!(methods.iter().filter(|name| *name == ".ctor").count(), 2);
    assert!(methods.iter().any(|name| name == "get_Name"));
    assert!(methods.iter().any(|name| name == "put_Name"));
    assert!(methods.iter().any(|name| name == "add_OnChanged"));
    assert!(methods.iter().any(|name| name == "get_Count"));

    let color = index.get("Test", "Color").next().expect("Color");
    assert_eq!(color.category(), TypeCategory::Enum);
    let values: Vec<(String, Option<i32>)> = color
        .fields()
        .filter(|field| field.name() != "value__")
        .map(|field| {
            let value = field
                .constant()
                .and_then(|constant| match constant.value() {
                    windows_metadata::Value::I32(value) => Some(value),
                    _ => None,
                });
            (field.name().to_string(), value)
        })
        .collect();
    assert_eq!(
        values,
        [
            ("Red".to_string(), Some(0)),
            ("Green".to_string(), Some(5)),
            ("Blue".to_string(), Some(6)),
        ]
    );

    let point = index.get("Test", "Point").next().expect("Point");
    assert_eq!(point.category(), TypeCategory::Struct);
    let fields: Vec<&str> = point.fields().map(|field| field.name()).collect();
    assert_eq!(fields, ["X", "Y"]);

    let interface = index.get("Test", "IWidget").next().expect("IWidget");
    assert_eq!(interface.category(), TypeCategory::Interface);

    let delegate = index.get("Test", "Changed").next().expect("Changed");
    assert_eq!(delegate.category(), TypeCategory::Delegate);
    assert!(delegate.methods().any(|method| method.name() == "Invoke"));

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn emits_field_style_and_protected_properties() {
    let source = r#"
        namespace Test
        {
            unsealed runtimeclass Widget
            {
                Widget();
                Boolean Visible;
                protected Single Width;
                protected Int32 Count { get; }
            }
        }
    "#;
    let (dir, winmd) = generate(source).unwrap_or_else(|error| panic!("{error}"));
    let index = Index::new(vec![File::read(&winmd).unwrap()]);
    let widget = index.get("Test", "Widget").next().expect("Widget");
    let methods: Vec<String> = widget
        .methods()
        .map(|method| method.name().to_string())
        .collect();
    for name in [
        "get_Visible",
        "put_Visible",
        "get_Width",
        "put_Width",
        "get_Count",
    ] {
        assert!(
            methods.iter().any(|method| method == name),
            "missing {name}"
        );
    }
    assert!(
        !methods.iter().any(|method| method == "put_Count"),
        "read-only property must not get a setter"
    );

    let width = widget
        .methods()
        .find(|method| method.name() == "get_Width")
        .expect("get_Width");
    assert_eq!(
        width.flags().0 & 0x7,
        0x4,
        "protected accessor must have Family visibility"
    );
    assert_ne!(
        width.flags().0 & 0x800,
        0,
        "property accessor must have SpecialName"
    );
    let visible = widget
        .methods()
        .find(|method| method.name() == "get_Visible")
        .expect("get_Visible");
    assert_eq!(
        visible.flags().0 & 0x7,
        0x6,
        "unprotected accessor must be public"
    );

    std::fs::remove_dir_all(dir).unwrap();
}

fn interface_impl_names(def: &windows_metadata::reader::TypeDef<'_>) -> Vec<String> {
    def.interface_impls()
        .map(|implementation| match implementation.interface(&[]) {
            Type::ClassName(name) => format!("{}.{}", name.namespace, name.name),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn honors_class_level_synthesized_interface_attributes() {
    let source = r#"
        namespace Test
        {
            [interface_name("Test.IWidget", 11111111-1111-1111-1111-111111111111)]
            [static_name("Test.IWidgetStatics", 22222222-2222-2222-2222-222222222222)]
            [constructor_name("Test.IWidgetFactory", 33333333-3333-3333-3333-333333333333)]
            runtimeclass Widget
            {
                Widget();
                Widget(String name);
                String Name { get; set; }
                static Int32 Count { get; }
            }
        }
    "#;
    let (dir, winmd) = generate(source).unwrap_or_else(|error| panic!("{error}"));
    let index = Index::new(vec![File::read(&winmd).unwrap()]);

    let widget = index.get("Test", "Widget").next().expect("Test.Widget");
    let implementations = interface_impl_names(&widget);
    assert!(
        implementations.contains(&"Test.IWidget".to_string()),
        "{implementations:?}"
    );
    let default = widget
        .interface_impls()
        .find(|implementation| implementation.find_attribute("DefaultAttribute").is_some())
        .expect("Widget has a default interface");
    assert_eq!(default.interface(&[]), Type::class_named("Test", "IWidget"));
    assert!(widget.find_attribute("StaticAttribute").is_some());
    assert!(widget.find_attribute("ActivatableAttribute").is_some());

    let interface = index.get("Test", "IWidget").next().expect("Test.IWidget");
    assert_eq!(
        guid_attribute(&interface),
        "11111111-1111-1111-1111-111111111111"
    );
    let methods: Vec<&str> = interface.methods().map(|method| method.name()).collect();
    assert!(methods.contains(&"get_Name"));
    assert!(methods.contains(&"put_Name"));

    let statics = index
        .get("Test", "IWidgetStatics")
        .next()
        .expect("Test.IWidgetStatics");
    assert_eq!(
        guid_attribute(&statics),
        "22222222-2222-2222-2222-222222222222"
    );
    assert!(statics.methods().any(|method| method.name() == "get_Count"));

    let factory = index
        .get("Test", "IWidgetFactory")
        .next()
        .expect("Test.IWidgetFactory");
    assert_eq!(
        guid_attribute(&factory),
        "33333333-3333-3333-3333-333333333333"
    );
    assert!(factory
        .methods()
        .any(|method| method.name() == "CreateInstance"));

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn splits_member_groups_into_named_interfaces() {
    let source = r#"
        namespace Test
        {
            runtimeclass Widget
            {
                Widget();
                String Name { get; set; }

                [interface_name("Test.IWidgetExtra", 44444444-4444-4444-4444-444444444444)]
                {
                    Int32 Extra { get; }
                }

                [static_name("Test.IWidgetExtraStatics", 55555555-5555-5555-5555-555555555555)]
                {
                    static Int32 ExtraCount { get; }
                }
            }
        }
    "#;
    let (dir, winmd) = generate(source).unwrap_or_else(|error| panic!("{error}"));
    let index = Index::new(vec![File::read(&winmd).unwrap()]);

    let widget = index.get("Test", "Widget").next().expect("Test.Widget");
    let implementations = interface_impl_names(&widget);
    assert!(
        implementations.contains(&"Test.IWidget".to_string()),
        "{implementations:?}"
    );
    assert!(
        implementations.contains(&"Test.IWidgetExtra".to_string()),
        "{implementations:?}"
    );
    assert!(widget.find_attribute("StaticAttribute").is_some());
    assert!(index.get("Test", "IWidgetStatics").next().is_none());

    let interface = index.get("Test", "IWidget").next().expect("Test.IWidget");
    let methods: Vec<&str> = interface.methods().map(|method| method.name()).collect();
    assert!(methods.contains(&"get_Name"));
    assert!(!methods.contains(&"get_Extra"));

    let extra = index
        .get("Test", "IWidgetExtra")
        .next()
        .expect("Test.IWidgetExtra");
    assert_eq!(
        guid_attribute(&extra),
        "44444444-4444-4444-4444-444444444444"
    );
    assert!(extra.methods().any(|method| method.name() == "get_Extra"));

    let extra_statics = index
        .get("Test", "IWidgetExtraStatics")
        .next()
        .expect("Test.IWidgetExtraStatics");
    assert_eq!(
        guid_attribute(&extra_statics),
        "55555555-5555-5555-5555-555555555555"
    );
    assert!(extra_statics
        .methods()
        .any(|method| method.name() == "get_ExtraCount"));

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_invalid_synthesized_interface_attributes() {
    let error = generate(
        r#"
        namespace Test
        {
            [constructor_name("Test.IFactory", 11111111-1111-1111-1111-111111111111)]
            runtimeclass Widget { Widget(); }
        }
        "#,
    )
    .expect_err("constructor_name without a parameterized constructor must fail");
    assert!(
        error.contains("requires at least one public parameterized constructor"),
        "{error}"
    );

    let error = generate(
        r#"
        namespace Test
        {
            runtimeclass Widget
            {
                Widget();
                [constructor_name("Test.IFactory", 11111111-1111-1111-1111-111111111111)]
                { Widget(Int32 value); }
            }
        }
        "#,
    )
    .expect_err("constructor_name on a member group must fail");
    assert!(error.contains("on a member group"), "{error}");
}

#[test]
fn preserves_explicit_interface_and_delegate_uuids() {
    let source = r#"
        namespace Test
        {
            [uuid("11111111-2222-3333-4444-555555555555")]
            interface I
            {
                Int32 M(Int32 value);
            }

            [uuid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")]
            delegate void D(Int32 value);
        }
    "#;
    let (dir, winmd) = generate(source).unwrap_or_else(|error| panic!("{error}"));
    let index = Index::new(vec![File::read(&winmd).unwrap()]);

    let interface = index.get("Test", "I").next().expect("Test.I");
    assert_eq!(
        guid_attribute(&interface),
        "11111111-2222-3333-4444-555555555555"
    );

    let delegate = index.get("Test", "D").next().expect("Test.D");
    assert_eq!(
        guid_attribute(&delegate),
        "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
    );

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn derives_abi_shaped_interface_guid() {
    let source = r#"
        namespace Test
        {
            interface I
            {
                Int32 Add(Int32 value, out Int32 doubled);
            }
        }
    "#;
    let (dir, winmd) = generate(source).unwrap_or_else(|error| panic!("{error}"));
    let index = Index::new(vec![File::read(&winmd).unwrap()]);
    let interface = index.get("Test", "I").next().expect("Test.I");

    let expected =
        winmdgen::guid::guid_from_interface_string("Test.I:HRESULT Add(Int32,Int32*,Int32*);");
    let expected = format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        expected.0,
        expected.1,
        expected.2,
        expected.3[0],
        expected.3[1],
        expected.3[2],
        expected.3[3],
        expected.3[4],
        expected.3[5],
        expected.3[6],
        expected.3[7]
    );
    assert_eq!(guid_attribute(&interface), expected);

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_malformed_explicit_uuid() {
    let error = generate(
        r#"
        namespace Test
        {
            [uuid("not-a-guid")]
            interface I { }
        }
        "#,
    )
    .expect_err("a malformed uuid must be rejected");
    assert!(error.contains("invalid `uuid`"), "{error}");
}

#[test]
fn rejects_unresolved_imports() {
    let error = generate(
        r#"
        import /* comment */ "base.idl";
        namespace Test
        {
            runtimeclass Widget { Widget(); }
        }
        "#,
    )
    .expect_err("imports must not be silently ignored");
    assert!(error.contains("import \"base.idl\""), "{error}");
}

#[test]
fn rejects_duplicate_declarations() {
    let error = generate(
        r#"
        namespace Test
        {
            runtimeclass Widget { Widget(); }
            runtimeclass Widget { Widget(); }
        }
        "#,
    )
    .expect_err("duplicate runtimeclass names must be rejected");
    assert!(error.contains("declared more than once"), "{error}");
}

#[test]
fn emits_midlrt_compatible_class_and_member_metadata() {
    let source = r#"
        namespace Test
        {
            interface IThing
            {
                String Label;
                void Get(out Int32 value);
            }

            enum Color
            {
                Red,
            }

            delegate void Changed(Int32 value);

            runtimeclass Widget : IThing
            {
                Widget();
                static Int32 Count { get; }
                void Set(Int32 value, out String text);
            }
        }
    "#;
    let (dir, winmd) = generate(source).unwrap_or_else(|error| panic!("{error}"));
    let index = Index::new(vec![File::read(&winmd).unwrap()]);

    let thing = index.get("Test", "IThing").next().expect("IThing");
    assert_eq!(thing.flags().0 & 0x1, 0x1, "standalone interface is public");
    let get = thing.methods().find(|m| m.name() == "Get").expect("Get");
    assert_eq!(
        get.impl_flags().0,
        0,
        "interface methods have no impl flags"
    );
    assert!(matches!(
        get.signature(&[]).types.as_slice(),
        [Type::RefMut(inner)] if **inner == Type::I32
    ));

    let widget = index.get("Test", "Widget").next().expect("Widget");
    assert!(widget.methods().any(|m| m.name() == "Get"));
    assert!(widget.methods().any(|m| m.name() == "get_Label"));
    let set = widget.methods().find(|m| m.name() == "Set").expect("Set");
    assert_eq!(
        set.impl_flags().0,
        3,
        "class methods use runtime impl flags"
    );
    assert!(matches!(
        set.signature(&[]).types.as_slice(),
        [Type::I32, Type::RefMut(inner)] if **inner == Type::String
    ));

    let default = index.get("Test", "IWidget").next().expect("IWidget");
    assert_eq!(default.category(), TypeCategory::Interface);

    let color = index.get("Test", "Color").next().expect("Color");
    let red = color.fields().find(|f| f.name() == "Red").expect("Red");
    assert_eq!(
        red.ty(),
        Type::ValueName(windows_metadata::TypeName::named("Test", "Color"))
    );
    let value = color
        .fields()
        .find(|f| f.name() == "value__")
        .expect("value__");
    assert_eq!(value.flags().0, 0x601);

    let changed = index.get("Test", "Changed").next().expect("Changed");
    let ctor = changed
        .methods()
        .find(|m| m.name() == ".ctor")
        .expect(".ctor");
    assert_eq!(
        ctor.signature(&[]).flags,
        windows_metadata::MethodCallAttributes::HASTHIS
    );
    assert_eq!(ctor.impl_flags().0, 3);
    let invoke = changed
        .methods()
        .find(|m| m.name() == "Invoke")
        .expect("Invoke");
    assert_eq!(
        invoke.signature(&[]).flags,
        windows_metadata::MethodCallAttributes::HASTHIS
    );

    std::fs::remove_dir_all(dir).unwrap();
}
