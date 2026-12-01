//! Parser regression tests.
//!
//! The grammar is a superset of the MIDL 3 grammar used by the MIDL language server.
//! Its own test assets (14 files covering comments, attributes, preprocessor lines,
//! interfaces, enums, structs, typedefs, ref/out parameters and constructors) are
//! vendored in `tests/assets`; every one of them must parse. The component's real IDL is
//! parsed as well, with assertions on the constructs the emitter relies on.

use std::path::PathBuf;

use winmdgen::idl::{self, AttrArg, Member, TypeSpec};

fn read(path: &PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| {
        panic!("cannot read `{}`: {error}", path.display());
    })
}

fn parse(path: &PathBuf) -> idl::Idl {
    let source = read(path);
    idl::parse(&source).unwrap_or_else(|error| {
        panic!("cannot parse `{}`:\n{error}", path.display());
    })
}

fn assets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/assets")
}

#[test]
fn parses_every_reference_asset() {
    let assets = assets();
    let mut paths: Vec<_> = std::fs::read_dir(&assets)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "idl"))
        .collect();
    paths.sort();
    assert!(
        paths.len() >= 14,
        "expected the vendored MIDL test assets in {}",
        assets.display()
    );

    for path in paths {
        let idl = parse(&path);
        assert!(
            !idl.namespaces.is_empty(),
            "`{}` parsed without a namespace",
            path.display()
        );
    }
}

#[test]
fn parses_small_demo() {
    let idl = parse(&assets().join("small_demo.idl"));
    let namespace = &idl.namespaces[0];
    assert_eq!(namespace.name, "DemoNamespace");
    let class = &namespace.classes[0];
    assert_eq!(class.name, "DemoClass");
    assert_eq!(class.ctors.len(), 1);
    assert!(class.ctors[0].params.is_empty());
    assert!(matches!(
        class.members[0],
        Member::Property {
            get: true,
            set: true,
            ..
        }
    ));
    assert!(matches!(
        class.members[1],
        Member::Method {
            ret: TypeSpec { ref name, .. },
            ref params,
            ..
        } if name == "Boolean" && params.len() == 1 && params[0].name == "demoParameter"
    ));
}

#[test]
fn parses_attributes_scopes_and_events() {
    let idl = parse(&assets().join("class_with_attributes.idl"));
    let class = &idl.namespaces[0].classes[0];
    assert!(class.unsealed);
    assert_eq!(class.attrs.len(), 2);
    assert_eq!(class.attrs[1].name, "webhosthidden");

    let scope = class
        .members
        .iter()
        .find(|member| matches!(member, Member::Scope { .. }))
        .expect("the `[OBSOLETE] { ... }` member block");
    let Member::Scope { attrs, members, .. } = scope else {
        unreachable!()
    };
    assert_eq!(attrs[0].name, "OBSOLETE");
    assert_eq!(members.len(), 2);

    let idl = parse(&assets().join("large_demo_class.idl"));
    let class = &idl.namespaces[0].classes[0];
    let event = class
        .members
        .iter()
        .find(|member| matches!(member, Member::Event { .. }))
        .expect("NameChanged event");
    let Member::Event { name, ty, .. } = event else {
        unreachable!()
    };
    assert_eq!(name, "NameChanged");
    assert_eq!(ty.name, "DemoNamespace.ValueChangedHandler");
    assert_eq!(ty.generics.len(), 2);
    assert!(class
        .members
        .iter()
        .any(|member| matches!(member, Member::Method { is_static: true, name, .. } if name == "DerivateClassNameAlias")));
}

#[test]
fn parses_enums_structs_typedefs_and_interfaces() {
    let idl = parse(&assets().join("enums.idl"));
    let namespace = &idl.namespaces[0];
    assert_eq!(namespace.enums[0].name, "DemoEnum");
    assert_eq!(namespace.enums[0].values.len(), 2);
    assert_eq!(namespace.enums[1].values[0].name, "SomeValue");
    assert_eq!(namespace.enums[1].values[1].nested.len(), 2);

    let idl = parse(&assets().join("struct.idl"));
    let value = &idl.namespaces[0].structs[0];
    assert_eq!(value.name, "DemoStruct");
    assert_eq!(value.fields[0].name, "demoInt");

    let idl = parse(&assets().join("typedef.idl"));
    let typedef = &idl.namespaces[0].typedefs[0];
    assert_eq!(typedef.name, "MyEventHandler");
    assert_eq!(typedef.ty.name, "Windows.Foundation.EventHandler");
    assert_eq!(typedef.ty.generics[0].name, "Int32");

    let idl = parse(&assets().join("interfaces.idl"));
    let namespace = &idl.namespaces[0];
    assert_eq!(namespace.interfaces.len(), 3);
    assert_eq!(namespace.interfaces[1].requires.len(), 2);
    assert_eq!(
        namespace.interfaces[2].extends[0].ty.name,
        "Windows.Foundation.IInspectable"
    );
    assert_eq!(namespace.interfaces[2].attrs[0].name, "uuid");
    assert_eq!(namespace.interfaces[2].attrs[1].name, "contract");
    assert_eq!(namespace.classes[0].extends[0].ty.name, "IDemoInterface");
    assert_eq!(namespace.classes[1].extends.len(), 2);
}

#[test]
fn parses_ref_out_and_preprocessor_assets() {
    let idl = parse(&assets().join("refout.idl"));
    let namespace = &idl.namespaces[0];
    let Member::Method { params, .. } = &namespace.interfaces[0].members[0] else {
        panic!("expected a method");
    };
    assert!(params[0].is_ref && params[0].ty.array);
    let Member::Method { params, .. } = &namespace.interfaces[1].members[0] else {
        panic!("expected a method");
    };
    assert!(params[0].out && !params[0].is_ref);

    // Preprocessor statements are trivia; both branches are parsed.
    let idl = parse(&assets().join("preprocessor.idl"));
    let names: Vec<_> = idl
        .namespaces
        .iter()
        .map(|namespace| namespace.name.as_str())
        .collect();
    assert_eq!(names, ["TestNamespace", "AlternateNamespace"]);
}

#[test]
fn parses_extended_midl_syntax() {
    let source = r#"
        namespace A.B
        {
            attribute MyAttribute
            {
                MyAttribute();
                Boolean Enabled;
            }

            [MyAttribute(Enabled = true)]
            enum E
            {
                A = 1,
                B,
                Group
                {
                    C,
                    D = 0x10,
                },
                Last,
            }

            typedef Windows.Foundation.EventHandler<Int32> Handler;

            interface I1 requires I2
            {
                void M([noexcept] out Int32 x);
                Int32[] Values { get; set; }
            }

            struct S
            {
                Boolean B;
                Int32 X, Y;
            }

            delegate Boolean D(Int32 x, String[] y);

            apicontract C {};
        };
    "#;
    let idl = idl::parse(source).expect("the extended MIDL syntax must parse");
    let namespace = &idl.namespaces[0];
    assert_eq!(namespace.name, "A.B");

    let value = &namespace.enums[0];
    assert_eq!(value.attrs[0].name, "MyAttribute");
    assert_eq!(value.attrs[0].named[0].1, AttrArg::Bool(true));
    assert_eq!(value.values[0].value, Some(1));
    assert_eq!(value.values[1].value, None);
    assert_eq!(value.values[2].nested.len(), 2);
    assert_eq!(value.values[2].nested[1].value, Some(16));
    assert_eq!(value.values[3].name, "Last");

    assert_eq!(namespace.typedefs[0].ty.generics[0].name, "Int32");

    let interface = &namespace.interfaces[0];
    assert_eq!(interface.requires[0].ty.name, "I2");
    let Member::Method { params, .. } = &interface.members[0] else {
        panic!("expected a method");
    };
    assert!(params[0].out);
    assert_eq!(params[0].attrs[0].name, "noexcept");
    let Member::Property { ty, .. } = &interface.members[1] else {
        panic!("expected a property");
    };
    assert_eq!(ty.name, "Int32");
    assert!(ty.array);

    let value = &namespace.structs[0];
    assert_eq!(value.fields.len(), 3);
    assert_eq!(value.fields[1].name, "X");
    assert_eq!(value.fields[2].name, "Y");

    let delegate = &namespace.delegates[0];
    assert_eq!(delegate.ret.name, "Boolean");
    assert_eq!(delegate.params[1].ty.name, "String");
    assert!(delegate.params[1].ty.array);

    assert_eq!(namespace.contracts[0].name, "C");

    // A UTF-8 BOM is common in files written by Visual Studio.
    let with_bom = format!("\u{feff}{source}");
    assert!(idl::parse(&with_bom).is_ok());
}

#[test]
fn parses_imports_with_comments_and_whitespace() {
    let source = r#"
        import /* before */ "base.idl" /* after */;
        import    "other.idl"   ;
        import
            "third.idl";
        namespace N
        {
            import /* nested */ "nested.idl";
        }
    "#;
    let idl = idl::parse(source).expect("imports must accept comments and arbitrary whitespace");
    assert_eq!(idl.imports, ["base.idl", "other.idl", "third.idl"]);
    assert_eq!(idl.namespaces[0].imports, ["nested.idl"]);
}

#[test]
fn type_names_exclude_void_and_event() {
    assert!(idl::parse("namespace N { interface I { void M(); } }").is_ok());
    assert!(idl::parse("namespace N { runtimeclass C { Event E { get; } } }").is_ok());
    // `event E;` is an incomplete event declaration, not a field whose type is `event`.
    assert!(idl::parse("namespace N { runtimeclass C { event E; } }").is_err());
    // `void` is only valid as a return type.
    assert!(idl::parse("namespace N { runtimeclass C { void V { get; } } }").is_err());
    // Dotted type names are checked segment by segment.
    assert!(idl::parse("namespace N { runtimeclass C { Foo.event E; } }").is_err());
}

#[test]
fn parses_protected_fields_and_properties() {
    let source = r#"
        namespace N
        {
            unsealed runtimeclass C
            {
                C();
                protected Single Width;
                protected Int32 Count { get; }
            }
        }
    "#;
    let idl = idl::parse(source).expect("protected members must parse");
    let class = &idl.namespaces[0].classes[0];
    assert!(matches!(
        &class.members[0],
        Member::Property {
            name,
            get: true,
            set: true,
            protected: true,
            ..
        } if name == "Width"
    ));
    assert!(matches!(
        &class.members[1],
        Member::Property {
            name,
            get: true,
            set: false,
            protected: true,
            ..
        } if name == "Count"
    ));
    assert!(idl::parse("namespace N { struct S { protected Int32 X; } }").is_err());
}

#[test]
fn tolerates_extra_semicolons_consistently() {
    let source = r#"
        namespace N
        {
            struct S { Int32 X;; }
            interface I { Int32 P { get; };; Int32 M();; }
            runtimeclass C { C();; Int32 V;;; }
        };
    "#;
    idl::parse(source).expect("extra semicolons are consistent empty declarations");
}

#[test]
fn parses_attributed_enum_groups() {
    let source = "namespace N { enum E { [A] Named { X, [B] Y }, [C] { Z } } }";
    let idl = idl::parse(source).expect("attributed enum groups must parse");
    let values = &idl.namespaces[0].enums[0].values;
    assert_eq!(values[0].name, "Named");
    assert_eq!(values[0].attrs[0].name, "A");
    assert_eq!(values[0].nested[0].name, "X");
    assert_eq!(values[0].nested[1].name, "Y");
    assert_eq!(values[0].nested[1].attrs[0].name, "B");
    assert_eq!(values[1].attrs[0].name, "C");
    assert_eq!(values[1].nested[0].name, "Z");
}

#[test]
fn parses_synthesized_interface_attributes() {
    let source = r#"
        namespace Test
        {
            [interface_name("Test.IWidget", 4bce0016-dd47-4350-8cb0-e171600ac896)]
            [static_name("Test.IWidgetStatics", f86a8c34-8d18-4c53-aebd-91e610a5e010)]
            [constructor_name("Test.IWidgetFactory", 07110532-4f59-4f3b-9ce5-25784c430507)]
            runtimeclass Widget
            {
                Widget();
                Widget(String name);
                String Name { get; set; }
                static Int32 Count { get; }
            }
        }
    "#;
    let idl = idl::parse(source).expect("synthesized-interface attributes must parse");
    let class = &idl.namespaces[0].classes[0];
    assert_eq!(class.attrs.len(), 3);
    assert_eq!(class.attrs[0].name, "interface_name");
    assert_eq!(
        class.attrs[0].positional[1],
        AttrArg::Guid("4bce0016-dd47-4350-8cb0-e171600ac896".to_string())
    );
    assert_eq!(class.attrs[1].name, "static_name");
    assert_eq!(class.attrs[2].name, "constructor_name");
}

#[test]
fn captures_documentation_comments() {
    let source = r#"
        namespace DemoNamespace
        {
            /// A class summary.
            /// Second line.
            [webhosthidden]
            runtimeclass C
            {
                /// Constructor summary.
                C();

                /// Method summary.
                /// <param name="value">The value.</param>
                void M(Int32 value, out String result);

                /// Property summary.
                Int32 P { get; set; }

                /// Event summary.
                event Windows.Foundation.EventHandler<Int32> E;

                /// Scope member summary.
                [interface_name("DemoNamespace.IC", 00000000-0000-0000-0000-000000000001)]
                {
                    /// Scoped method summary.
                    void Scoped();
                }

                // Ordinary comment; not documentation.
                void NoDoc();
            }

            /// Enum summary.
            enum Values
            {
                /// First value.
                First,
                Second,
                /// Group summary.
                Group
                {
                    /// Nested value.
                    Nested,
                },
            }

            /// Struct summary.
            struct S
            {
                /// Field summary.
                Int32 X;
            }

            /// Delegate summary.
            delegate void Handler(String value);

            /// Typedef summary.
            typedef Int32 MyInt;
        }

        namespace Other
        {
            /// Other class.
            runtimeclass OtherC { OtherC(); }
        }
    "#;
    let idl = idl::parse(source).expect("documentation comments must parse");
    assert_eq!(idl.namespaces.len(), 2);

    let namespace = &idl.namespaces[0];
    let class = &namespace.classes[0];
    assert_eq!(class.doc.as_deref(), Some("A class summary.\nSecond line."));
    assert_eq!(class.ctors[0].doc.as_deref(), Some("Constructor summary."));

    let Member::Method { doc, params, .. } = &class.members[0] else {
        panic!("expected the documented method");
    };
    assert_eq!(
        doc.as_deref(),
        Some("Method summary.\n<param name=\"value\">The value.</param>")
    );
    assert_eq!(params.len(), 2);

    let Member::Property { doc, .. } = &class.members[1] else {
        panic!("expected the documented property");
    };
    assert_eq!(doc.as_deref(), Some("Property summary."));
    let Member::Event { doc, .. } = &class.members[2] else {
        panic!("expected the documented event");
    };
    assert_eq!(doc.as_deref(), Some("Event summary."));

    let Member::Scope { doc, members, .. } = &class.members[3] else {
        panic!("expected the documented scope");
    };
    assert_eq!(doc.as_deref(), Some("Scope member summary."));
    let Member::Method { doc, .. } = &members[0] else {
        panic!("expected the documented scoped method");
    };
    assert_eq!(doc.as_deref(), Some("Scoped method summary."));

    let Member::Method { doc, .. } = &class.members[4] else {
        panic!("expected the undocumented method");
    };
    assert!(doc.is_none(), "ordinary comments are not documentation");

    let value = &namespace.enums[0];
    assert_eq!(value.doc.as_deref(), Some("Enum summary."));
    assert_eq!(value.values[0].doc.as_deref(), Some("First value."));
    assert!(value.values[1].doc.is_none());
    assert_eq!(value.values[2].doc.as_deref(), Some("Group summary."));
    assert_eq!(
        value.values[2].nested[0].doc.as_deref(),
        Some("Nested value.")
    );

    let value = &namespace.structs[0];
    assert_eq!(value.doc.as_deref(), Some("Struct summary."));
    assert_eq!(value.fields[0].doc.as_deref(), Some("Field summary."));

    assert_eq!(
        namespace.delegates[0].doc.as_deref(),
        Some("Delegate summary.")
    );
    assert_eq!(
        namespace.typedefs[0].doc.as_deref(),
        Some("Typedef summary.")
    );

    assert_eq!(
        idl.namespaces[1].classes[0].doc.as_deref(),
        Some("Other class.")
    );
}

#[test]
fn captures_block_documentation_comments() {
    let source = r#"
        namespace N
        {
            /**
             * Block summary.
             * <remarks>More detail.</remarks>
             */
            runtimeclass C
            {
                C();
            }
        }
    "#;
    let idl = idl::parse(source).expect("block documentation comments must parse");
    assert_eq!(
        idl.namespaces[0].classes[0].doc.as_deref(),
        Some("Block summary.\n<remarks>More detail.</remarks>")
    );
}

#[test]
fn documentation_comment_lookalikes_are_ignored() {
    let source = r#"
        namespace N
        {
            /*
            /// Not documentation: inside a block comment.
            */
            [Description("/// not documentation: inside a string")]
            runtimeclass C { C(); }

            //// Not documentation: four slashes.
            enum E { A }

            /**/
            /// Real documentation.
            struct S { Int32 X; }
        }
    "#;
    let idl = idl::parse(source).expect("comment lookalikes must parse");
    let namespace = &idl.namespaces[0];
    assert!(namespace.classes[0].doc.is_none());
    assert!(namespace.enums[0].doc.is_none());
    assert_eq!(
        namespace.structs[0].doc.as_deref(),
        Some("Real documentation.")
    );
}

#[test]
fn rejects_incomplete_declarations() {
    assert!(idl::parse("namespace DemoNamespace { runtimeclass }").is_err());
    assert!(idl::parse("runtimeclass DemoClass {}").is_err());
    assert!(idl::parse("namespace N { enum E { A = } }").is_err());
    assert!(idl::parse("import \"base.idl\"").is_err());
}

#[test]
fn parses_named_attribute_arguments() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../winui-markdown/metadata/markdown.idl");
    let idl = parse(&path);
    let namespace = &idl.namespaces[0];
    assert_eq!(namespace.name, "XamlToolkit.WinUI.Markdown");
    // MarkdownTextBlock, MarkdownView, LinkClickedEventArgs, XamlMetaDataProvider.
    assert_eq!(namespace.classes.len(), 4);

    let class = namespace
        .classes
        .iter()
        .find(|class| class.name == "MarkdownTextBlock")
        .expect("MarkdownTextBlock");
    let content_property = class
        .attrs
        .iter()
        .find(|attr| attr.name == "Microsoft.UI.Xaml.Markup.ContentProperty")
        .expect("ContentProperty attribute");
    assert_eq!(content_property.named.len(), 1);
    assert_eq!(content_property.named[0].0, "Name");
    assert_eq!(
        content_property.named[0].1,
        AttrArg::Str("Text".to_string())
    );

    let template_part = class
        .attrs
        .iter()
        .find(|attr| attr.name == "TemplatePart")
        .expect("TemplatePart attribute");
    assert_eq!(template_part.named.len(), 2);
    assert_eq!(template_part.named[0].0, "Name");
    assert_eq!(
        template_part.named[0].1,
        AttrArg::Str("PART_MarkdownContainer".to_string())
    );
    assert_eq!(template_part.named[1].0, "Type");
    let AttrArg::Path(ty) = &template_part.named[1].1 else {
        panic!("TemplatePart.Type must be a type name");
    };
    assert_eq!(ty.name, "Microsoft.UI.Xaml.Controls.Grid");

    // The direct2D control repeats the pattern with several template parts; their order in
    // the IDL must survive parsing.
    let view = namespace
        .classes
        .iter()
        .find(|class| class.name == "MarkdownView")
        .expect("MarkdownView");
    let part_names: Vec<&str> = view
        .attrs
        .iter()
        .filter(|attr| attr.name == "TemplatePart")
        .map(|attr| match &attr.named[0].1 {
            AttrArg::Str(name) => name.as_str(),
            other => panic!("TemplatePart.Name must be a string, got {other:?}"),
        })
        .collect();
    assert_eq!(
        part_names,
        ["PART_ScrollViewer", "PART_ContentSizer", "PART_SurfaceHost"]
    );

    let event = class
        .members
        .iter()
        .find(|member| matches!(member, Member::Event { .. }))
        .expect("LinkClicked event");
    let Member::Event { ty, .. } = event else {
        unreachable!()
    };
    assert_eq!(ty.name, "Windows.Foundation.EventHandler");
    assert_eq!(ty.generics[0].name, "LinkClickedEventArgs");

    assert!(class
        .members
        .iter()
        .any(|member| matches!(member, Member::Property { is_static: true, name, .. } if name == "TextProperty")));

    let provider = namespace
        .classes
        .iter()
        .find(|class| class.name == "XamlMetaDataProvider")
        .expect("XamlMetaDataProvider");
    assert_eq!(
        provider.extends[0].ty.name,
        "Microsoft.UI.Xaml.Markup.IXamlMetadataProvider"
    );
    assert_eq!(provider.ctors.len(), 1);
}
