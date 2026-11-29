//! The component's own build-script helpers: the pinned package table, downloading the
//! packages from nuget.org into the build's own cache, the bindgen `.winmd` inputs, and
//! the theme dictionary's XBF/PRI build.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---------------------------------------------------------------------------
// Package table
// ---------------------------------------------------------------------------

/// One package the component's build script reads.
///
/// The versions are the ones the C# side (`winui-markdown-csharp`) resolves, so both sides
/// build against the same metadata. Each row can be overridden with its environment
/// variable.
pub struct SdkPackage {
    pub id: &'static str,
    pub version: &'static str,
    pub version_env: &'static str,
}

pub const SDK_PACKAGES: &[SdkPackage] = &[
    SdkPackage {
        id: "Microsoft.WindowsAppSDK.Foundation",
        version: "1.8.260803002",
        version_env: "WINUI_APP_SDK_FOUNDATION_VERSION",
    },
    SdkPackage {
        id: "Microsoft.WindowsAppSDK.InteractiveExperiences",
        version: "1.8.260708001",
        version_env: "WINUI_APP_SDK_INTERACTIVE_EXPERIENCES_VERSION",
    },
    SdkPackage {
        id: "Microsoft.WindowsAppSDK.WinUI",
        version: "1.8.260803003",
        version_env: "WINUI_APP_SDK_WINUI_VERSION",
    },
    // The Windows API contract winmds (`Windows.Foundation.FoundationContract`,
    // `Windows.Foundation.UniversalApiContract`) the component's metadata references
    // for framework types. They ship in no Windows App SDK package; this one is on
    // nuget.org.
    SdkPackage {
        id: "Microsoft.Windows.SDK.Contracts",
        version: "10.0.28000.2705",
        version_env: "WINUI_SDK_CONTRACTS_VERSION",
    },
];

/// The packages this component's build script itself reads: the winmd compiler,
/// bindgen and XBF tooling come from WinUI, InteractiveExperiences and Foundation, and
/// the metadata's framework-type contracts from the SDK contracts package.
const COMPONENT_PACKAGE_IDS: &[&str] = &[
    "Microsoft.WindowsAppSDK.Foundation",
    "Microsoft.WindowsAppSDK.InteractiveExperiences",
    "Microsoft.WindowsAppSDK.WinUI",
    "Microsoft.Windows.SDK.Contracts",
];

/// The pinned version of a package from [`SDK_PACKAGES`] (environment override first).
pub fn package_version(id: &str) -> Result<String, String> {
    let package = SDK_PACKAGES
        .iter()
        .find(|package| package.id.eq_ignore_ascii_case(id))
        .ok_or_else(|| format!("`{id}` is not in the build script's package table"))?;
    if let Ok(version) = std::env::var(package.version_env)
        && !version.trim().is_empty()
    {
        return Ok(version.trim().to_string());
    }
    Ok(package.version.to_string())
}

// ---------------------------------------------------------------------------
// Package resolution: the build's own download cache
// ---------------------------------------------------------------------------

/// The build script's package cache (`<target>/winui-packages/<lowercase-id>/<version>/`).
///
/// This is the only packages root the component uses: a machine with no NuGet cache and no
/// preset builds straight from nuget.org.
pub fn download_cache_root() -> PathBuf {
    target_dir().join("winui-packages")
}

/// Cargo's target directory, from `OUT_DIR` (`<target>/<profile>/build/<crate>-<hash>/out`
/// or `.../build/<crate>/<hash>/out` depending on Cargo's build-dir layout, and
/// `<target>/<triple>/<profile>/build/...` for a `--target` build). Cargo writes a
/// `CACHEDIR.TAG` at the target root *and* in each `<triple>` directory, so the root is the
/// outermost tagged ancestor: walking a fixed number of ancestors would land on
/// `target/<triple>` for a cross build, which would give each architecture its own (cold)
/// package cache.
fn target_dir() -> PathBuf {
    if let Ok(out_dir) = std::env::var("OUT_DIR") {
        let mut root = None;
        for ancestor in Path::new(&out_dir).ancestors().skip(2) {
            if ancestor.join("CACHEDIR.TAG").is_file() {
                root = Some(ancestor.to_path_buf());
            }
        }
        if let Some(root) = root {
            return root;
        }
    }
    std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("target")
}

/// The profile directory (`<target>/<profile>`, or `<target>/<triple>/<profile>` for a
/// `--target` build): where the crate's own artifacts (the DLL and the theme PRI) are
/// staged next to each other.
///
/// Cargo sets `PROFILE`; the directory is then found by name so both build-dir layouts
/// (`<crate>-<hash>` and `<crate>/<hash>`) work.
pub fn profile_dir() -> PathBuf {
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".to_string());
    if let Ok(out_dir) = std::env::var("OUT_DIR")
        && let Some(dir) = Path::new(&out_dir).ancestors().find(|ancestor| {
            ancestor
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == profile.as_str())
        })
    {
        return dir.to_path_buf();
    }
    std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("target")
        .join(profile)
}

/// Ensures every package the component reads is extracted in [`download_cache_root`] and
/// returns that root. Packages that already carry their completion marker are used as-is;
/// the rest are downloaded from nuget.org.
pub fn resolve_packages_root() -> Result<PathBuf, String> {
    let cache = download_cache_root();
    for id in COMPONENT_PACKAGE_IDS {
        let version = package_version(id)?;
        ensure_package(&cache, id, &version)?;
    }
    Ok(cache)
}

/// The extracted directory of one package (`<lowercase-id>/<version>`).
fn package_path(cache: &Path, id: &str, version: &str) -> PathBuf {
    cache.join(id.to_ascii_lowercase()).join(version)
}

/// The extracted directory of one package in the download cache, which must be complete.
pub fn package_of(cache: &Path, id: &str) -> Result<PathBuf, String> {
    let version = package_version(id)?;
    let package = package_path(cache, id, &version);
    if !package.join(".nuget-package-complete").is_file() {
        return Err(format!(
            "`{}` is not downloaded (missing `.nuget-package-complete`)",
            package.display()
        ));
    }
    Ok(package)
}

/// Downloads and extracts `id` `version` unless its completion marker is present. A failed
/// or interrupted download/extraction is discarded so the next build starts clean.
fn ensure_package(cache: &Path, id: &str, version: &str) -> Result<(), String> {
    let package_dir = package_path(cache, id, version);
    let marker = package_dir.join(".nuget-package-complete");
    if marker.is_file() {
        return Ok(());
    }
    if package_dir.exists() {
        std::fs::remove_dir_all(&package_dir).map_err(|error| {
            format!(
                "cannot clear the incomplete download `{}`: {error}",
                package_dir.display()
            )
        })?;
    }
    std::fs::create_dir_all(&package_dir).map_err(|error| {
        format!(
            "cannot create the download directory `{}`: {error}",
            package_dir.display()
        )
    })?;

    let url = format!("https://www.nuget.org/api/v2/package/{id}/{version}");
    let nupkg = package_dir.join(format!(".{version}.nupkg"));
    println!("cargo:warning=Downloading {url}");
    if let Err(error) = download(&url, &nupkg, id, version) {
        let _ = std::fs::remove_dir_all(&package_dir);
        return Err(error);
    }

    println!(
        "cargo:warning=Extracting {id} {version} into `{}`",
        package_dir.display()
    );
    if let Err(error) = extract(&nupkg, &package_dir, id) {
        let _ = std::fs::remove_dir_all(&package_dir);
        return Err(error);
    }
    let _ = std::fs::remove_file(&nupkg);
    std::fs::write(&marker, format!("{url}\n")).map_err(|error| {
        format!(
            "cannot write the completion marker `{}`: {error}",
            marker.display()
        )
    })?;
    Ok(())
}

/// Five retries with a short delay, as the previous `curl --retry 5` did.
const DOWNLOAD_ATTEMPTS: usize = 6;
const RETRY_DELAY: Duration = Duration::from_secs(2);

/// Downloads `url` to `destination`, retrying transient failures. Every error names the
/// URL, the package and - for an HTTP failure - the status.
fn download(url: &str, destination: &Path, id: &str, version: &str) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut error = String::new();
    for attempt in 0..DOWNLOAD_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RETRY_DELAY);
        }
        match fetch(&agent, url, destination, id, version) {
            Ok(()) => return Ok(()),
            Err(last) => error = last,
        }
    }
    Err(error)
}

fn fetch(
    agent: &ureq::Agent,
    url: &str,
    destination: &Path,
    id: &str,
    version: &str,
) -> Result<(), String> {
    let response = agent.get(url).call().map_err(|error| match error {
        ureq::Error::StatusCode(status) => {
            format!("downloading `{url}` for {id} {version} failed with HTTP {status}")
        }
        error => format!("downloading `{url}` for {id} {version} failed: {error}"),
    })?;
    let (_, body) = response.into_parts();
    let mut reader = body.into_reader();
    let mut file = std::fs::File::create(destination).map_err(|error| {
        format!(
            "cannot create `{}` for {id} {version}: {error}",
            destination.display()
        )
    })?;
    std::io::copy(&mut reader, &mut file).map_err(|error| {
        format!(
            "cannot write `{url}` to `{}`: {error}",
            destination.display()
        )
    })?;
    file.flush()
        .map_err(|error| format!("cannot write `{}`: {error}", destination.display()))?;
    if std::fs::metadata(destination)
        .map(|metadata| metadata.len() == 0)
        .unwrap_or(true)
    {
        return Err(format!("`{url}` produced an empty file"));
    }
    Ok(())
}

/// Extracts a `.nupkg` (a zip) into `package_dir` and verifies the nuspec landed.
fn extract(nupkg: &Path, package_dir: &Path, id: &str) -> Result<(), String> {
    let file = std::fs::File::open(nupkg)
        .map_err(|error| format!("cannot open `{}`: {error}", nupkg.display()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| {
        format!(
            "cannot read `{}` as a zip archive: {error}",
            nupkg.display()
        )
    })?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|error| {
            format!(
                "cannot read entry {index} of `{}`: {error}",
                nupkg.display()
            )
        })?;
        let Some(name) = entry.enclosed_name() else {
            return Err(format!(
                "`{}` contains an entry with an unsafe path",
                nupkg.display()
            ));
        };
        let destination = package_dir.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&destination)
                .map_err(|error| format!("cannot create `{}`: {error}", destination.display()))?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create `{}`: {error}", parent.display()))?;
        }
        let mut out = std::fs::File::create(&destination)
            .map_err(|error| format!("cannot create `{}`: {error}", destination.display()))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|error| format!("cannot extract `{}`: {error}", destination.display()))?;
    }

    let nuspec = package_dir.join(format!("{}.nuspec", id.to_ascii_lowercase()));
    if !nuspec.is_file() {
        return Err(format!(
            "`{}` did not contain `{}` after extraction",
            nupkg.display(),
            nuspec.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Metadata inputs for windows-bindgen
// ---------------------------------------------------------------------------

fn newest_subdir(parent: &Path) -> Result<PathBuf, String> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(parent)
        .map_err(|error| format!("cannot read `{}`: {error}", parent.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs.pop()
        .ok_or_else(|| format!("no subdirectory in `{}`", parent.display()))
}

/// The `.winmd` inputs a Windows App SDK app should feed to `windows-bindgen`, in the
/// order the reactor metadata tool uses them. `"default"` is appended so `Windows.*`
/// resolves from `windows-default`.
pub fn metadata_inputs(packages: &Path) -> Result<Vec<PathBuf>, String> {
    let winui = package_of(packages, "Microsoft.WindowsAppSDK.WinUI")?;
    let foundation = package_of(packages, "Microsoft.WindowsAppSDK.Foundation")?;
    let interactive = package_of(packages, "Microsoft.WindowsAppSDK.InteractiveExperiences")?;

    let interactive_metadata = newest_subdir(&interactive.join("metadata"))?;
    let inputs = [
        winui.join("metadata").join("Microsoft.UI.Xaml.winmd"),
        // `Microsoft.UI.Text.FontWeights` and friends (used by the markdown control and
        // by any control that typesets text) live in their own metadata.
        winui.join("metadata").join("Microsoft.UI.Text.winmd"),
        foundation
            .join("metadata")
            .join("Microsoft.Windows.Foundation.winmd"),
        foundation
            .join("metadata")
            .join("Microsoft.Windows.ApplicationModel.Resources.winmd"),
        interactive_metadata.join("Microsoft.UI.winmd"),
        interactive_metadata.join("Microsoft.Foundation.winmd"),
        interactive_metadata.join("Microsoft.Graphics.winmd"),
    ];
    for input in &inputs {
        if !input.is_file() {
            return Err(format!("missing metadata input `{}`", input.display()));
        }
    }
    let mut result: Vec<PathBuf> = inputs.to_vec();
    result.push(PathBuf::from("default"));
    Ok(result)
}

/// The Windows API contract winmds the component's metadata references for framework
/// types (`Windows.Foundation.EventHandler`, `Windows.Foundation.Uri`, …). They ship in
/// the SDK contracts package, not in the Windows App SDK packages.
pub fn contract_inputs(packages: &Path) -> Result<Vec<PathBuf>, String> {
    let contracts = package_of(packages, "Microsoft.Windows.SDK.Contracts")?
        .join("ref")
        .join("netstandard2.0");
    let files = [
        contracts.join("Windows.Foundation.FoundationContract.winmd"),
        contracts.join("Windows.Foundation.UniversalApiContract.winmd"),
    ];
    for file in &files {
        if !file.is_file() {
            return Err(format!("missing contract metadata `{}`", file.display()));
        }
    }
    Ok(files.to_vec())
}

// ---------------------------------------------------------------------------
// The component's theme dictionary: XBF + PRI
// ---------------------------------------------------------------------------

pub mod theme;
pub mod xaml_compiler;
