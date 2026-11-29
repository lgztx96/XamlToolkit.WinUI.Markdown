//! The component's theme dictionary: `themes/Generic.xaml` -> XBF -> PRI.
//!
//! Two XBF backends are available:
//!
//! * `genxbf` (default): `tools/xbfgen-rs` calls `GenXbf.dll` directly and answers its
//!   metadata questions from the component winmd, so no runtimeclass member rows are
//!   needed. See [`gen_xbf_path`].
//! * `xaml-compiler` (legacy, kept temporarily): `XamlCompiler.exe` in CppWinRT mode,
//!   driven by a JSON input file; its implementation is in `xaml_compiler.rs`.
//!
//! The backend is chosen with `WINUI_MARKDOWN_XBF_BACKEND` (`genxbf` or `xaml-compiler`;
//! unset means `genxbf`). Both feed the same `makepri` step, which stores the XBF where
//! WinUI's default-style lookup asks for it:
//! `Files/XamlToolkit.WinUI.Markdown/Themes/Generic.xbf`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{package_of, profile_dir};

/// The component's namespace: also the winmd's assembly name, the PRI's index name, and
/// the first segment of the dictionary's resource path.
pub(super) const NAMESPACE: &str = "XamlToolkit.WinUI.Markdown";

const BACKEND_ENV: &str = "WINUI_MARKDOWN_XBF_BACKEND";

/// Which tool produces the XBF.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Backend {
    GenXbf,
    XamlCompiler,
}

impl Backend {
    fn from_env() -> Result<Self, String> {
        match std::env::var(BACKEND_ENV).as_deref() {
            Ok("") | Ok("genxbf") | Err(_) => Ok(Self::GenXbf),
            Ok("xaml-compiler") | Ok("xamlcompiler") => Ok(Self::XamlCompiler),
            Ok(value) => Err(format!(
                "unsupported `{BACKEND_ENV}={value}` (use `genxbf` or `xaml-compiler`)"
            )),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::GenXbf => "genxbf",
            Self::XamlCompiler => "xaml-compiler",
        }
    }
}

/// The selected backend's inputs (the tool itself and, for XamlCompiler, its metadata).
enum Compiler {
    GenXbf(PathBuf),
    XamlCompiler(super::xaml_compiler::References),
}

impl Compiler {
    fn from_env(packages: &Path) -> Result<(Backend, Self), String> {
        let backend = Backend::from_env()?;
        let compiler = match backend {
            Backend::GenXbf => Self::GenXbf(gen_xbf_path(packages)?),
            Backend::XamlCompiler => {
                Self::XamlCompiler(super::xaml_compiler::references(packages)?)
            }
        };
        Ok((backend, compiler))
    }

    fn add_inputs(&self, inputs: &mut Vec<PathBuf>) {
        match self {
            Self::GenXbf(path) => inputs.push(path.clone()),
            Self::XamlCompiler(references) => {
                inputs.push(references.xaml_compiler.clone());
                inputs.extend(references.files.iter().cloned());
            }
        }
    }
}

/// Builds `themes/Generic.xaml` into the component's PRI, next to the DLL.
pub fn generate(packages: &Path, manifest_dir: &Path) -> Result<(), String> {
    let winmd = manifest_dir
        .join("metadata")
        .join(format!("{NAMESPACE}.winmd"));
    let xaml = manifest_dir.join("themes/Generic.xaml");
    let out = profile_dir().join(format!("{NAMESPACE}.pri"));
    let make_pri = make_pri_path(manifest_dir)?;
    let (backend, compiler) = Compiler::from_env(packages)?;

    let mut inputs = vec![
        winmd.clone(),
        xaml.clone(),
        make_pri.clone(),
        manifest_dir.join("build_support/theme.rs"),
        manifest_dir.join("build_support/xaml_compiler.rs"),
    ];
    compiler.add_inputs(&mut inputs);
    // The output name does not change when the backend changes, so record which one wrote
    // the current PRI; otherwise switching backends would look up-to-date by mtime.
    let stamp = profile_dir().join(format!("{NAMESPACE}.xbf-backend"));
    if is_fresh(&out, &inputs) && stamp_matches(&stamp, backend.name()) {
        return Ok(());
    }

    let stage = Path::new(&std::env::var("OUT_DIR").unwrap_or_default()).join("theme");
    if stage.exists() {
        fs::remove_dir_all(&stage)
            .map_err(|error| format!("cannot reset `{}`: {error}", stage.display()))?;
    }
    fs::create_dir_all(&stage)
        .map_err(|error| format!("cannot create `{}`: {error}", stage.display()))?;

    let xbf = match &compiler {
        Compiler::GenXbf(gen_xbf) => {
            let xbf = stage.join("Themes").join("Generic.xbf");
            fs::create_dir_all(xbf.parent().unwrap())
                .map_err(|error| format!("cannot create the XBF directory: {error}"))?;
            xbfgen::generate(&winmd, &xaml, gen_xbf, &xbf)?;
            xbf
        }
        Compiler::XamlCompiler(references) => {
            super::xaml_compiler::compile(&stage, &xaml, &winmd, references)?
        }
    };
    make_pri_file(&stage, &xbf, &make_pri, &out)?;
    fs::write(&stamp, backend.name())
        .map_err(|error| format!("cannot write `{}`: {error}", stamp.display()))?;
    Ok(())
}

/// GenXbf.dll for the architecture this build script runs on.
fn gen_xbf_path(packages: &Path) -> Result<PathBuf, String> {
    let winui = package_of(packages, "Microsoft.WindowsAppSDK.WinUI")?;
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        other => {
            return Err(format!(
                "no GenXbf.dll for the build host architecture `{other}`"
            ));
        }
    };
    let path = winui.join("tools").join(arch).join("GenXbf.dll");
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("missing the XBF backend `{}`", path.display()))
    }
}

fn make_pri_path(manifest_dir: &Path) -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("WINUI_MAKEPRI") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
    }
    let path = manifest_dir.join("tools/makepri/makepri.exe");
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "missing `{}` (set `WINUI_MAKEPRI` to a MakePri.exe)",
            path.display()
        ))
    }
}

/// Writes the staged XBF as `Files/<namespace>/Themes/Generic.xbf` and indexes it.
fn make_pri_file(stage: &Path, xbf: &Path, make_pri: &Path, out: &Path) -> Result<(), String> {
    let embed = stage.join("embed");
    let staged = embed.join(NAMESPACE).join("Themes").join("Generic.xbf");
    fs::create_dir_all(staged.parent().unwrap())
        .map_err(|error| format!("cannot create the resource directory: {error}"))?;
    fs::copy(xbf, &staged).map_err(|error| format!("cannot stage the XBF: {error}"))?;
    fs::write(
        embed.join("embed.resfiles"),
        format!("{NAMESPACE}\\Themes\\Generic.xbf"),
    )
    .map_err(|error| format!("cannot write `embed.resfiles`: {error}"))?;

    let config = r#"<?xml version="1.0" encoding="utf-8"?>
<resources targetOsVersion="10.0.0" majorVersion="1">
  <index root="embed" startIndexAt="embed.resfiles">
    <default>
      <qualifier name="Language" value="en-US" />
      <qualifier name="Contrast" value="standard" />
      <qualifier name="Scale" value="200" />
      <qualifier name="HomeRegion" value="001" />
      <qualifier name="TargetSize" value="256" />
      <qualifier name="LayoutDirection" value="LTR" />
      <qualifier name="DXFeatureLevel" value="DX9" />
      <qualifier name="Configuration" value="" />
      <qualifier name="AlternateForm" value="" />
      <qualifier name="Platform" value="UAP" />
    </default>
    <indexer-config type="RESFILES" qualifierDelimiter="." />
    <indexer-config type="EMBEDFILES" />
  </index>
</resources>
"#;
    fs::write(stage.join("priconfig.xml"), config)
        .map_err(|error| format!("cannot write `priconfig.xml`: {error}"))?;

    let _ = fs::remove_file(out);
    let config_path = stage.join("priconfig.xml");
    use std::ffi::OsStr;
    run(
        make_pri,
        &[
            OsStr::new("new"),
            OsStr::new("/pr"),
            stage.as_os_str(),
            OsStr::new("/cf"),
            config_path.as_os_str(),
            OsStr::new("/of"),
            out.as_os_str(),
            OsStr::new("/in"),
            OsStr::new(NAMESPACE),
            OsStr::new("/o"),
        ],
        stage,
    )?;
    if !out.is_file() {
        return Err(format!("MakePri produced no `{}`", out.display()));
    }
    Ok(())
}

pub(super) fn run(tool: &Path, args: &[&std::ffi::OsStr], cwd: &Path) -> Result<(), String> {
    let output = Command::new(tool)
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|error| format!("cannot run `{}`: {error}", tool.display()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "`{}` failed ({}):\n{}{}",
        tool.display(),
        output.status,
        decode(&output.stderr),
        decode(&output.stdout)
    ))
}

/// MakePri prints UTF-16 on a Windows console; its output ends up readable in a build
/// error.
fn decode(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[..bytes.len().min(64)].contains(&0) {
        let (pairs, _) = bytes.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn stamp_matches(path: &Path, backend: &str) -> bool {
    fs::read_to_string(path)
        .map(|value| value.trim() == backend)
        .unwrap_or(false)
}

fn is_fresh(out: &Path, inputs: &[PathBuf]) -> bool {
    let Ok(output) = fs::metadata(out).and_then(|metadata| metadata.modified()) else {
        return false;
    };
    inputs.iter().all(|input| {
        fs::metadata(input)
            .and_then(|metadata| metadata.modified())
            .map(|modified| modified <= output)
            .unwrap_or(false)
    })
}
