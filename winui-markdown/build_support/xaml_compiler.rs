//! The legacy theme-XBF backend: `XamlCompiler.exe` in CppWinRT mode.
//!
//! Kept alongside the GenXbf backend so the previous route can be selected with
//! `WINUI_MARKDOWN_XBF_BACKEND=xaml-compiler`. The compiler resolves `<Setter Property="…">`
//! against the runtimeclass's class rows (winmdgen writes them) and is driven by a JSON
//! input file; see `theme.rs` for the shared PRI packaging.

use std::fs;
use std::path::{Path, PathBuf};

use super::newest_subdir;
use super::package_of;
use super::theme::{NAMESPACE, run};

/// The metadata the compiler resolves framework types against, plus the compiler itself.
pub(super) struct References {
    pub(super) files: Vec<PathBuf>,
    pub(super) xaml_compiler: PathBuf,
    gen_xbf_dir: PathBuf,
}

pub(super) fn references(packages: &Path) -> Result<References, String> {
    let winui = package_of(packages, "Microsoft.WindowsAppSDK.WinUI")?;
    let foundation = package_of(packages, "Microsoft.WindowsAppSDK.Foundation")?;
    let interactive = package_of(packages, "Microsoft.WindowsAppSDK.InteractiveExperiences")?;
    let contracts = package_of(packages, "Microsoft.Windows.SDK.Contracts")?
        .join("ref")
        .join("netstandard2.0");
    let interactive_metadata = newest_subdir(&interactive.join("metadata"))?;

    let files = vec![
        winui.join("metadata/Microsoft.UI.Xaml.winmd"),
        winui.join("metadata/Microsoft.UI.Text.winmd"),
        foundation.join("metadata/Microsoft.Windows.Foundation.winmd"),
        foundation.join("metadata/Microsoft.Windows.ApplicationModel.Resources.winmd"),
        interactive_metadata.join("Microsoft.UI.winmd"),
        interactive_metadata.join("Microsoft.Foundation.winmd"),
        interactive_metadata.join("Microsoft.Graphics.winmd"),
        contracts.join("Windows.Foundation.FoundationContract.winmd"),
        contracts.join("Windows.Foundation.UniversalApiContract.winmd"),
    ];
    for file in &files {
        if !file.is_file() {
            return Err(format!(
                "missing XAML reference metadata `{}`",
                file.display()
            ));
        }
    }

    let xaml_compiler = winui.join("tools/net472/XamlCompiler.exe");
    if !xaml_compiler.is_file() {
        return Err(format!(
            "missing the XAML compiler `{}`",
            xaml_compiler.display()
        ));
    }

    Ok(References {
        files,
        xaml_compiler,
        gen_xbf_dir: winui.join("tools"),
    })
}

/// Compiles the dictionary and returns the XBF (`stage/Themes/Generic.xbf`).
pub(super) fn compile(
    stage: &Path,
    xaml: &Path,
    xaml_assembly: &Path,
    references: &References,
) -> Result<PathBuf, String> {
    let page = stage.join("Themes").join("Generic.xaml");
    fs::create_dir_all(page.parent().unwrap())
        .map_err(|error| format!("cannot create the page directory: {error}"))?;
    fs::copy(xaml, &page).map_err(|error| format!("cannot stage `{}`: {error}", xaml.display()))?;
    let input_json = stage.join("input.json");
    let output_json = stage.join("output.json");
    let xbf = stage.join("Themes").join("Generic.xbf");
    let _ = fs::remove_file(&output_json);

    let input = serde_json::json!({
        "ProjectPath": path_string(&stage.join("component.proj")),
        "Language": "CppWinRT",
        "LanguageSourceExtension": ".cpp",
        "OutputPath": format!("{}\\", path_string(stage)),
        "ReferenceAssemblies": references.files.iter().map(|path| metadata_entry(path)).collect::<Vec<_>>(),
        "ReferenceAssemblyPaths": [],
        "TargetPlatformMinVersion": "10.0.17763.0",
        "ForceSharedStateShutdown": false,
        "DisableXbfGeneration": false,
        "DisableXbfLineInfo": false,
        "EnableXBindDiagnostics": false,
        "XamlApplications": serde_json::Value::Null,
        "XamlPages": [{
            "DependentUpon": "",
            "FullPath": path_string(&page),
            "ItemSpec": "Themes/Generic.xaml",
            "IsSystemReference": false,
            "IsNuGetReference": false,
            "IsStaticLibraryReference": false,
            "MSBuild_Link": "",
            "MSBuild_TargetPath": "",
            "MSBuild_XamlResourceMapName": "",
            "MSBuild_XamlComponentResourceLocation": "",
        }],
        "LocalAssembly": [metadata_entry(xaml_assembly)],
        "ProjectName": NAMESPACE,
        "IsPass1": false,
        "RootNamespace": NAMESPACE,
        "OutputType": "Library",
        "PriIndexName": NAMESPACE,
        "FeatureControlFlags": "",
        "XAMLFingerprint": false,
        "UseVCMetaManaged": true,
        "FingerprintIgnorePaths": [],
        "CompileMode": "RealBuildPass2",
        "SavedStateFile": path_string(&stage.join("saved-state.xml")),
        "GenXbfPath": format!("{}\\", path_string(&references.gen_xbf_dir)),
        "IgnoreSpecifiedTargetPlatformMinVersion": false,
    });
    fs::write(
        &input_json,
        serde_json::to_vec(&input)
            .map_err(|error| format!("cannot serialize the compiler input: {error}"))?,
    )
    .map_err(|error| format!("cannot write `{}`: {error}", input_json.display()))?;

    run(
        &references.xaml_compiler,
        &[input_json.as_os_str(), output_json.as_os_str()],
        stage,
    )?;
    let output: serde_json::Value = serde_json::from_slice(
        &fs::read(&output_json)
            .map_err(|error| format!("the XAML compiler wrote no output: {error}"))?,
    )
    .map_err(|error| format!("cannot read the XAML compiler output: {error}"))?;
    let mut errors = vec![];
    for entry in output["MSBuildLogEntries"].as_array().into_iter().flatten() {
        match entry["Type"].as_u64() {
            Some(1) => errors.push(format!(
                "{}: {}",
                entry["ErrorCode"].as_str().unwrap_or("error"),
                entry["Message"].as_str().unwrap_or_default()
            )),
            Some(2) => println!(
                "cargo:warning=theme: {}: {}",
                entry["ErrorCode"].as_str().unwrap_or("warning"),
                entry["Message"].as_str().unwrap_or_default()
            ),
            _ => {}
        }
    }
    if !errors.is_empty() {
        return Err(format!(
            "the XAML compiler rejected the dictionary:\n{}",
            errors.join("\n")
        ));
    }
    if !xbf.is_file() {
        return Err(format!(
            "the XAML compiler produced no XBF (`{}`)",
            xbf.display()
        ));
    }
    Ok(xbf)
}

fn metadata_entry(path: &Path) -> serde_json::Value {
    let path = path_string(path);
    serde_json::json!({
        "DependentUpon": "",
        "FullPath": path,
        "ItemSpec": path,
        "IsSystemReference": false,
        "IsNuGetReference": false,
        "IsStaticLibraryReference": false,
        "MSBuild_Link": "",
        "MSBuild_TargetPath": "",
        "MSBuild_XamlResourceMapName": "",
        "MSBuild_XamlComponentResourceLocation": "",
    })
}

/// A path as the XAML compiler expects it.
///
/// Cargo's new build-dir layout is `<target>/<profile>/build/<crate>/<hash>/out`, so
/// `OUT_DIR` can contain a `/`. The compiler computes the output files' directories from
/// `ProjectPath`/`OutputPath`/`FullPath` and flattens them when those strings mix
/// separators (writing `theme/Generic.xbf` instead of `theme/Themes/Generic.xbf`), so hand
/// it Windows paths only.
fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}
