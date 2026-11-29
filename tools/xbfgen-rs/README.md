# xbfgen-rs

Compiles one XAML file to XBF by calling the Windows App SDK's `GenXbf.dll`
(`Write` export) with an `IXbfMetadataProvider` implemented in Rust.

`GenXbf.dll` is the XAML compiler's XBF writer. The compiler front end asks it for the
local types used by the markup; this crate answers those questions from a `.winmd`:

* `GetXamlType(fullName)` resolves the runtime class in the metadata,
* `BaseType` reads the class's `extends` row,
* `IsConstructible`, `IsCollection` and `IsDictionary` come from the class flags,
  activation/static attributes, and its collection interfaces.

Framework types are not resolved further: `GenXbf` carries its own trusted schema for
them and only queries the provider about the component's types. `ContentProperty`
returns nothing for the same reason.

This skips `XamlCompiler.exe` and with it the compiler's dependence on runtimeclass
*member rows* (midlrt duplicates the default interface's members onto the class; the
component's winmd does not need to).

## Usage

Command line:

```
xbfgen-rs --winmd component.winmd --xaml Generic.xaml \
          --genxbf <WinUI package>/tools/x64/GenXbf.dll --out Generic.xbf
```

Library:

```rust
xbfgen::generate(winmd, xaml, genxbf, output)?;
```

The component's build script (`winui-markdown/build_support/theme.rs`) uses the library;
the XBF is then indexed into the component's PRI with `makepri`.
