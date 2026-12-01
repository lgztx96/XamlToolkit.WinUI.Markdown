//! Documentation XML writer tests.

use winmdgen::docs::{self, DocLanguage, DocOptions};
use winmdgen::idl::{self, Member};

fn render(source: &str, options: &DocOptions) -> String {
    let idl = idl::parse(source).expect("the test IDL must parse");
    docs::render(&idl, options)
}

fn options() -> DocOptions {
    DocOptions {
        language: DocLanguage::Winrt,
        assembly_name: Some("Test.Component".to_string()),
        ..DocOptions::default()
    }
}

fn csharp_options() -> DocOptions {
    DocOptions {
        language: DocLanguage::Csharp,
        ..options()
    }
}

#[test]
fn writes_documentation_for_every_declaration_kind() {
    let source = r#"
        namespace Demo
        {
            /// Image provider.
            interface IImageProvider
            {
                /// Gets an image.
                Windows.Foundation.IAsyncOperation<Windows.Storage.Streams.IRandomAccessStream> GetImageAsync(Windows.Foundation.Uri uri);
            }

            /// The widget.
            [TemplatePart(Name = "PART_Root")]
            runtimeclass Widget
            {
                /// Creates a widget.
                Widget();

                /// Creates a widget from a URI.
                Widget(Windows.Foundation.Uri uri);

                /// Copies text.
                /// <param name="text">The text.</param>
                void Copy(String text);

                /// A property.
                String Name { get; set; }

                /// A field-style property.
                Boolean IsPlain;

                /// An event.
                event Windows.Foundation.EventHandler<Int32> Changed;

                /// Scoped member.
                {
                    /// Scoped method.
                    void Scoped(out Int32 value);
                }
            }

            /// A delegate.
            delegate void Handler(String value);

            /// An enum.
            enum Values
            {
                /// One.
                One,
                Two,
                /// Group.
                Group
                {
                    /// Three.
                    Three,
                },
            }

            /// A struct.
            struct Point
            {
                /// X coordinate.
                Int32 X;
                Int32 Y;
            }

            /// A typedef.
            typedef Int32 MyInt;
        }
    "#;
    let xml = render(source, &options());

    assert!(xml.contains("<name>Test.Component</name>"));
    assert!(xml.contains(r#"<member name="T:Demo.Widget">"#));
    assert!(xml.contains(r#"<member name="T:Demo.IImageProvider">"#));
    assert!(xml.contains(r#"<member name="T:Demo.Handler">"#));
    assert!(xml.contains(r#"<member name="T:Demo.Values">"#));
    assert!(xml.contains(r#"<member name="T:Demo.Point">"#));

    assert!(xml.contains(r#"<member name="M:Demo.Widget.#ctor">"#));
    assert!(xml.contains(r#"<member name="M:Demo.Widget.#ctor(Windows.Foundation.Uri)">"#));
    assert!(xml.contains(r#"<member name="M:Demo.Widget.Copy(String)">"#));
    assert!(xml.contains(r#"<param name="text">The text.</param>"#));
    assert!(xml.contains(r#"<member name="M:Demo.Widget.Scoped(Int32@)">"#));
    assert!(xml.contains(r#"<member name="P:Demo.Widget.Name">"#));
    // MIDL class fields without accessors are projected as properties, not CLR fields.
    assert!(xml.contains(r#"<member name="P:Demo.Widget.IsPlain">"#));
    assert!(xml.contains(r#"<member name="E:Demo.Widget.Changed">"#));
    assert!(xml.contains(
        r#"<member name="M:Demo.IImageProvider.GetImageAsync(Windows.Foundation.Uri)">"#
    ));

    assert!(xml.contains(r#"<member name="F:Demo.Values.One">"#));
    assert!(xml.contains(r#"<member name="F:Demo.Values.Three">"#));
    assert!(
        !xml.contains("F:Demo.Values.Group"),
        "enum groups scope members and are not emitted"
    );
    assert!(xml.contains(r#"<member name="F:Demo.Point.X">"#));
    assert!(
        !xml.contains("Demo.MyInt"),
        "typedefs produce no metadata rows"
    );
    assert!(
        !xml.contains("Demo.Values.Two"),
        "undocumented declarations are omitted by default"
    );
}

#[test]
fn qualifies_local_types_and_resolves_typedefs() {
    let source = r#"
        namespace Demo
        {
            runtimeclass Widget
            {
                Widget();
                /// Uses a local type.
                void Use(Widget widget, MyInt value);
                /// Uses arrays and output parameters.
                void Arrays(out Int32[] values, Widget[] widgets);
            }

            typedef Int32 MyInt;
        }
    "#;
    let xml = render(source, &options());
    assert!(xml.contains(r#"<member name="M:Demo.Widget.Use(Demo.Widget,Int32)">"#));
    assert!(xml.contains(r#"<member name="M:Demo.Widget.Arrays(Int32[]@,Demo.Widget[])">"#));
}

#[test]
fn preserves_xml_fragments_and_escapes_plain_text() {
    let source = r#"
        namespace Demo
        {
            /// <summary>Already XML.</summary>
            /// <remarks>Kept as written.</remarks>
            runtimeclass C
            {
                C();
                /// A & B < C.
                void Plain();
            }
        }
    "#;
    let xml = render(source, &options());
    assert!(xml.contains("<summary>Already XML.</summary>"));
    assert!(xml.contains("<remarks>Kept as written.</remarks>"));
    assert!(!xml.contains("<summary>Already XML.</summary>\n<summary>"));
    assert!(xml.contains("<summary>A &amp; B &lt; C.</summary>"));
}

#[test]
fn includes_undocumented_entries_when_requested() {
    let source = r#"
        namespace Demo
        {
            /// Documented.
            runtimeclass C
            {
                C();
                String Undocumented { get; }
            }
        }
    "#;
    let mut options = options();
    options.include_undocumented = true;
    let xml = render(source, &options);
    assert!(xml.contains(r#"<member name="P:Demo.C.Undocumented" />"#));
}

#[test]
fn maps_csharp_projection_type_names() {
    let source = r#"
        namespace Demo
        {
            runtimeclass Widget
            {
                /// Creates a widget.
                Widget();
                /// Creates a widget from a URI.
                Widget(Windows.Foundation.Uri uri);
                /// Appends text.
                void Append(String text);
                /// Uses projected types.
                void Types(
                    Int32 a, Boolean b, Double c, Char16 d, UInt8 e, Guid f, Object g,
                    Windows.Foundation.Uri uri,
                    Windows.Foundation.EventHandler<Int32> handler,
                    Windows.Foundation.Collections.IVector<String> vector,
                    Windows.Foundation.Collections.IVectorView<String> view,
                    Windows.Foundation.Collections.IMap<String, Int32> map,
                    Windows.Foundation.Collections.IMapView<String, Int32> map_view,
                    Windows.Foundation.Collections.IIterable<Int32> iterable,
                    Windows.Foundation.Collections.IKeyValuePair<String, Int32> pair,
                    Windows.Foundation.IReference<Int32> reference,
                    Windows.Foundation.DateTime when,
                    Windows.Foundation.TimeSpan span,
                    Windows.Foundation.TypedEventHandler<String, Int32> typed,
                    Microsoft.UI.Xaml.Interop.IBindableVector bindable,
                    MyInt alias);
            }

            typedef Int32 MyInt;
        }
    "#;
    let xml = render(source, &csharp_options());

    assert!(xml.contains(r#"<member name="M:Demo.Widget.Append(System.String)">"#));
    assert!(xml.contains(r#"<member name="M:Demo.Widget.#ctor(System.Uri)">"#));
    assert!(xml.contains("System.Int32,System.Boolean,System.Double,System.Char,System.Byte,System.Guid,System.Object,System.Uri"));
    assert!(xml.contains("System.EventHandler{System.Int32}"));
    assert!(xml.contains("System.Collections.Generic.IList{System.String}"));
    assert!(xml.contains("System.Collections.Generic.IReadOnlyList{System.String}"));
    assert!(xml.contains("System.Collections.Generic.IDictionary{System.String,System.Int32}"));
    assert!(
        xml.contains("System.Collections.Generic.IReadOnlyDictionary{System.String,System.Int32}")
    );
    assert!(xml.contains("System.Collections.Generic.IEnumerable{System.Int32}"));
    assert!(xml.contains("System.Collections.Generic.KeyValuePair{System.String,System.Int32}"));
    assert!(xml.contains("System.Nullable{System.Int32}"));
    assert!(xml.contains("System.DateTimeOffset,System.TimeSpan"));
    // Not in CsWinRT's custom mapping table: the WinRT name is the projection name, but
    // its generic arguments still use their C# names.
    assert!(xml.contains("Windows.Foundation.TypedEventHandler{System.String,System.Int32}"));
    assert!(xml.contains("System.Collections.IList"));
    // Typedefs are resolved before the language mapping.
    assert!(xml.contains(",System.Int32)"));
}

#[test]
fn qualifies_shorthand_winrt_types_and_maps_more_csharp_types() {
    let source = r#"
        namespace Demo
        {
            runtimeclass C
            {
                /// Creates a vector from values.
                C(IIterable<Double> values);
                /// Sets the type to look for.
                static void SetAncestorType(Microsoft.UI.Xaml.FrameworkElement element, Windows.UI.Xaml.Interop.TypeName value);
                /// Sets the command.
                static void SetCommand(Microsoft.UI.Xaml.Documents.Hyperlink link, Microsoft.UI.Xaml.Input.ICommand command);
            }
        }
    "#;
    let winrt = render(source, &options());
    assert!(winrt.contains(
        r#"<member name="M:Demo.C.#ctor(Windows.Foundation.Collections.IIterable{Double})">"#
    ));

    let csharp = render(source, &csharp_options());
    assert!(csharp.contains(
        r#"<member name="M:Demo.C.#ctor(System.Collections.Generic.IEnumerable{System.Double})">"#
    ));
    assert!(csharp.contains(
        r#"<member name="M:Demo.C.SetAncestorType(Microsoft.UI.Xaml.FrameworkElement,System.Type)">"#
    ));
    assert!(csharp.contains(
        r#"<member name="M:Demo.C.SetCommand(Microsoft.UI.Xaml.Documents.Hyperlink,System.Windows.Input.ICommand)">"#
    ));
}

#[test]
fn maps_event_registration_token_to_winrt_runtime_type() {
    let source = r#"
        namespace Demo
        {
            static runtimeclass Events
            {
                /// Removes a handler.
                static void Remove(Windows.Foundation.EventRegistrationToken token);
            }
        }
    "#;
    let xml = render(source, &csharp_options());
    assert!(xml.contains(r#"<member name="M:Demo.Events.Remove(WinRT.EventRegistrationToken)">"#));
}

#[test]
fn documents_protected_fields_and_properties_as_properties() {
    let source = r#"
        namespace Demo
        {
            unsealed runtimeclass C
            {
                C();
                /// A protected field-style property.
                protected Single Width;
                /// A protected accessor property.
                protected Int32 Count { get; }
            }
        }
    "#;
    let idl = idl::parse(source).expect("protected members must parse");
    let class = &idl.namespaces[0].classes[0];
    let Member::Property {
        protected,
        get,
        set,
        ..
    } = &class.members[0]
    else {
        panic!("expected the protected field-style property");
    };
    assert!(*protected && *get && *set);
    let Member::Property {
        protected,
        get,
        set,
        ..
    } = &class.members[1]
    else {
        panic!("expected the protected accessor property");
    };
    assert!(*protected && *get && !*set);

    let xml = render(source, &csharp_options());
    assert!(xml.contains(r#"<member name="P:Demo.C.Width">"#));
    assert!(xml.contains(r#"<member name="P:Demo.C.Count">"#));
}

#[test]
fn generate_docs_merges_namespaces_across_files() {
    let dir = std::env::temp_dir().join(format!(
        "winmdgen-docs-merge-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let first = dir.join("widget.idl");
    let second = dir.join("host.idl");
    let output = dir.join("Demo.xml");
    std::fs::write(
        &first,
        "namespace Demo { runtimeclass Widget { Widget(); } }",
    )
    .unwrap();
    std::fs::write(
        &second,
        r#"
            namespace Demo
            {
                runtimeclass Host
                {
                    Host();
                    /// Uses a widget declared in another file.
                    void Use(Widget widget);
                }
            }
        "#,
    )
    .unwrap();
    winmdgen::generate_docs(&[first.clone(), second.clone()], &output, &csharp_options())
        .expect("docs generation must merge namespaces");
    let xml = std::fs::read_to_string(&output).unwrap();
    assert!(xml.contains(r#"<member name="M:Demo.Host.Use(Demo.Widget)">"#));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn supports_nested_namespaces() {
    let source = r#"
        namespace Demo
        {
            namespace Sub
            {
                /// Nested type.
                runtimeclass C
                {
                    C();
                }
            }
        }
    "#;
    let xml = render(source, &options());
    assert!(xml.contains(r#"<member name="T:Demo.Sub.C">"#));
}
