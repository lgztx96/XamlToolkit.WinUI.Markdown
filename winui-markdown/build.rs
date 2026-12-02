//! Build for the markdown control: the WinRT bindings the control uses, and the
//! component's own theme dictionary (`themes/Generic.xaml` -> XBF -> PRI).
//!
//! The *application* side of the build - the self-contained Windows App SDK runtime, the
//! register-free manifest and its own `resources.pri` - belongs to the executable. The C#
//! sample builds it with the Windows App SDK targets.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

// The component's own copy of the build-script helpers it uses (see the module header).
// A `#[path]` module in the build script's crate root resolves relative to this file.
#[path = "build_support/mod.rs"]
mod support;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=filters.txt");
    println!("cargo:rerun-if-changed=filters-delegate.txt");
    println!("cargo:rerun-if-changed=metadata/markdown.idl");
    println!("cargo:rerun-if-changed=themes/Generic.xaml");
    println!("cargo:rerun-if-changed=tools/makepri/makepri.exe");

    // The Markdown parser: md4c's C source, built for UTF-16 so its offsets and WCHAR
    // buffers match WinRT and DirectWrite. Its HTML entity table is ported to Rust
    // (`src/parse/entities.rs`), so `entity.c` is not compiled.
    for file in ["md4c.c", "md4c.h"] {
        println!("cargo:rerun-if-changed=vendor/md4c/{file}");
    }
    cc::Build::new()
        .file("vendor/md4c/md4c.c")
        .include("vendor/md4c")
        .define("MD4C_USE_UTF16", None)
        .warnings(false)
        .compile("md4c");

    // Download cache: every per-package version override.
    for variable in [
        "WINUI_APP_SDK_FOUNDATION_VERSION",
        "WINUI_APP_SDK_INTERACTIVE_EXPERIENCES_VERSION",
        "WINUI_APP_SDK_WINUI_VERSION",
        "WINUI_SDK_CONTRACTS_VERSION",
        // Selects the theme XBF backend (`genxbf` by default, or `xaml-compiler`).
        "WINUI_MARKDOWN_XBF_BACKEND",
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    // The build's own download cache (`target/winui-packages`), filled from nuget.org.
    let packages = support::resolve_packages_root()
        .unwrap_or_else(|error| panic!("cannot locate the Windows App SDK packages: {error}"));

    // The Windows App SDK metadata the component is built against.
    let inputs = support::metadata_inputs(&packages)
        .unwrap_or_else(|error| panic!("cannot locate Windows App SDK metadata: {error}"));
    // The framework types the component's metadata references (`Windows.Foundation.Uri`,
    // `Windows.Foundation.EventHandler`, …) come from the Windows API contracts.
    let contracts = support::contract_inputs(&packages)
        .unwrap_or_else(|error| panic!("cannot locate the Windows API contracts: {error}"));
    // `default` adds the Windows.Win32 metadata bundled with windows-default (the flat
    // `Windows::Win32` surface: activation, buffers, Direct2D, DirectWrite, D3D11, DXGI).

    // --- our component's metadata: IDL -> winmd --------------------------------------
    // The IDL is the source of truth for the control's surface; the generated `.winmd`
    // is what a C# or C++ consumer references.
    // The file name *is* the metadata assembly name (the WinRT "contract" a projection
    // reports, e.g. in CsWinRT's `WindowsRuntimeType` attribute), so it is the component's
    // namespace, not an arbitrary label.
    let winmd = manifest_dir.join("metadata/XamlToolkit.WinUI.Markdown.winmd");
    let metadata_references: Vec<PathBuf> = inputs
        .iter()
        .filter(|path| path.to_string_lossy() != "default")
        .cloned()
        .chain(contracts.iter().cloned())
        .collect();
    winmdgen::generate(
        &manifest_dir.join("metadata/markdown.idl"),
        &winmd,
        &metadata_references,
    )
    .unwrap_or_else(|error| panic!("cannot compile the component metadata: {error}"));

    // --- the theme dictionary: Generic.xaml -> XBF -> PRI ----------------------------
    // The component carries its own theme resources:
    // the compiled dictionary lands in `XamlToolkit.WinUI.Markdown.pri` next to the DLL,
    // where a consuming application merges it into its resource index.
    support::theme::generate(&packages, &manifest_dir)
        .unwrap_or_else(|error| panic!("cannot build the component's theme PRI: {error}"));

    // --- bindings -------------------------------------------------------------------
    let mut args: Vec<String> = vec!["--in".into()];
    // The component's own metadata comes first: its types are what the control
    // implements.
    args.push(winmd.to_string_lossy().into_owned());
    args.extend(
        inputs
            .iter()
            .map(|path| path.to_string_lossy().into_owned()),
    );
    args.extend(
        contracts
            .iter()
            .map(|path| path.to_string_lossy().into_owned()),
    );
    args.push("default".into());
    args.extend(
        [
            "--out",
            "src/bindings.rs",
            "--filter-file",
            "filters.txt",
            "--modules",
            "--implement",
            "XamlToolkit.WinUI.Markdown.IMarkdownTextBlock",
            "--implement",
            "XamlToolkit.WinUI.Markdown.IMarkdownTextBlockStatics",
            "--implement",
            "XamlToolkit.WinUI.Markdown.IMarkdownView",
            "--implement",
            "XamlToolkit.WinUI.Markdown.ILinkClickedEventArgs",
            "--implement",
            "XamlToolkit.WinUI.Markdown.ILinkClickedEventArgsFactory",
            "--implement",
            "XamlToolkit.WinUI.Markdown.IMarkdownTextRangeOffsets",
            "--implement",
            "XamlToolkit.WinUI.Markdown.IMarkdownViewStatics",
            "--implement",
            "Microsoft.UI.Xaml.Controls.IControlOverrides",
            "--implement",
            "Microsoft.UI.Xaml.IFrameworkElementOverrides",
            // The provider's type and member objects (`src/xaml`): `#[implement]` needs the
            // generated `_Impl` traits and vtable constructors.
            "--implement",
            "Microsoft.UI.Xaml.Markup.IXamlType",
            "--implement",
            "Microsoft.UI.Xaml.Markup.IXamlMember",
            "--implement",
            "Microsoft.UI.Xaml.Markup.IXamlMetadataProvider",
            // The Win32 activation interface the class factories implement.
            "--implement",
            "Windows.Win32.IActivationFactory",
            // The inline object for images and other fixed-size boxes in text layouts.
            "--implement",
            "Windows.Win32.IDWriteInlineObject",
            "--implement",
            "Microsoft.UI.Xaml.IUIElementOverrides",
            "--implement",
            "Microsoft.UI.Xaml.Automation.Peers.IAutomationPeerOverrides",
            "--implement",
            "Microsoft.UI.Xaml.Automation.Provider.ITextProvider",
            "--implement",
            "Microsoft.UI.Xaml.Automation.Provider.ITextRangeProvider",
            // The control is the only composition target: plain grids use the
            // generated `Grid::new()` (the composable factory with a null base).
            "--compose",
            "Microsoft.UI.Xaml.Controls.Control",
            "--compose",
            "Microsoft.UI.Xaml.Automation.Peers.FrameworkElementAutomationPeer",
            "--dead-code",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    windows_bindgen::bindgen(args);

    // The module layout still nests the event-handler `*Box` companions under their
    // delegate's namespace while other namespaces refer to them by bare name.
    fix_event_handler_boxes(&manifest_dir.join("src/bindings.rs"));

    // --- the callable event-handler delegate ----------------------------------------
    // Minimal-mode delegate bindings hide `Invoke`, but this control raises
    // `LinkClicked` itself and must call the application's handler. A second,
    // non-minimal pass over just `Windows.Foundation.EventHandler` emits the safe
    // `Invoke` wrapper; the main bindings have to stay minimal because `--compose`
    // requires it.
    let foundation_contract = contracts
        .iter()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().contains("FoundationContract"))
        })
        .unwrap_or_else(|| panic!("cannot locate the Foundation contract metadata"));
    windows_bindgen::bindgen(vec![
        "--in".to_owned(),
        foundation_contract.to_string_lossy().into_owned(),
        "--out".to_owned(),
        "src/delegate_bindings.rs".to_owned(),
        "--filter-file".to_owned(),
        "filters-delegate.txt".to_owned(),
        "--modules".to_owned(),
        "--dead-code".to_owned(),
    ]);
    add_delegate_invoke(&manifest_dir.join("src/delegate_bindings.rs"));
}

/// windows-bindgen 0.101 emits the delegate vtable but no callable `Invoke`; the control
/// raises `LinkClicked` itself and needs one.
fn add_delegate_invoke(path: &Path) {
    let mut source = read_file(path);
    source = source.replace("Invoke: unsafe extern", "pub(crate) Invoke: unsafe extern");
    source.push_str(
        r#"
impl<T: windows_core::RuntimeType + windows_core::Interface + 'static>
    crate::delegate_bindings::Windows::Foundation::EventHandler<T>
{
    pub(crate) fn Invoke(
        &self,
        sender: &windows_core::IInspectable,
        args: &T,
    ) -> windows_core::Result<()> {
        unsafe {
            (windows_core::Interface::vtable(self).Invoke)(
                windows_core::Interface::as_raw(self),
                windows_core::Interface::as_raw(sender),
                core::mem::transmute_copy::<T, windows_core::imp::AbiType<T>>(args),
            )
            .ok()
        }
    }
}
"#,
    );
    write_file(path, &source);
}

/// Qualifies the event-handler `*Box` references in the generated bindings and makes the
/// companions crate-visible, so the nested (non-flat) output compiles.
///
/// The generated file is formatted with one item per line and one namespace level per
/// four spaces, so the enclosing module of each `struct *Box<` can be read from the
/// indentation. The names of the companions are unique across the generated namespaces.
fn fix_event_handler_boxes(path: &Path) {
    let source = read_file(path);
    let mut modules: Vec<(usize, String)> = Vec::new();
    let mut boxes: HashMap<String, String> = HashMap::new();
    let mut patched = String::with_capacity(source.len());

    for line in source.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();

        if trimmed == "}" {
            while modules
                .last()
                .is_some_and(|(module_indent, _)| *module_indent >= indent)
            {
                modules.pop();
            }
        } else if let Some(name) = trimmed
            .strip_prefix("pub mod ")
            .and_then(|rest| rest.strip_suffix(" {"))
        {
            while modules
                .last()
                .is_some_and(|(module_indent, _)| *module_indent >= indent)
            {
                modules.pop();
            }
            modules.push((indent, name.to_string()));
        } else if let Some(rest) = trimmed.strip_prefix("struct ")
            && let Some(name) = rest.split('<').next()
            && name.ends_with("Box")
        {
            let module = modules
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join("::");
            boxes.entry(name.to_string()).or_insert(module);
            patched.push_str(&line.replacen("struct ", "pub(crate) struct ", 1));
            patched.push('\n');
            continue;
        } else if line.contains("const VTABLE") && !line.contains("pub(crate) const VTABLE") {
            // The companion's vtable is read from the referencing modules too.
            patched.push_str(&line.replacen("const VTABLE", "pub(crate) const VTABLE", 1));
            patched.push('\n');
            continue;
        }

        patched.push_str(line);
        patched.push('\n');
    }
    assert!(
        !boxes.is_empty(),
        "no event-handler boxes found; update fix_event_handler_boxes"
    );

    let mut fixed = String::with_capacity(patched.len());
    for line in patched.lines() {
        let mut line = line.to_string();
        for (name, module) in &boxes {
            let path = if module.is_empty() {
                format!("crate::bindings::{name}")
            } else {
                format!("crate::bindings::{module}::{name}")
            };
            // The generated file is not always formatted: some one-line event methods
            // spell the reference `& NameBox::<…>`.
            for bare in [format!("&{name}::"), format!("& {name}::")] {
                if line.contains(&bare) {
                    line = line.replace(&bare, &format!("&{path}::"));
                }
            }
        }
        fixed.push_str(&line);
        fixed.push('\n');
    }

    write_file(path, &fixed);
}

fn read_file(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read `{}`: {error}", path.display()))
}

fn write_file(path: &Path, contents: &str) {
    fs::write(path, contents)
        .unwrap_or_else(|error| panic!("cannot patch `{}`: {error}", path.display()))
}
