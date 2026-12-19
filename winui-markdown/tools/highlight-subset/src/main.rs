//! Builds `highlight-subset.zst` at the crate root from the vendored tm-grammars and
//! tm-themes JSON in `highlight-subset/`. Run from anywhere:
//! `cargo run --release --manifest-path tools/highlight-subset/Cargo.toml`

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use giallo::Registry;

/// Grammar ids (the tm-grammars JSON name equals the file id).
const GRAMMARS: &[&str] = &[
    "bat",
    "c",
    "cpp",
    "csharp",
    "css",
    "diff",
    "docker",
    "go",
    "groovy",
    "html",
    "ini",
    "java",
    "javascript",
    "json",
    "jsonc",
    "kotlin",
    "less",
    "lua",
    "make",
    "markdown",
    "objective-c",
    "perl",
    "php",
    "powershell",
    "python",
    "ruby",
    "rust",
    "scss",
    "shellscript",
    "sql",
    "swift",
    "toml",
    "tsx",
    "typescript",
    "xml",
    "yaml",
];

const THEMES: &[&str] = &["github-light", "github-dark", "light-plus", "dark-plus"];

/// Extra fence tags and betlang labels (`cs`, `shell`, `dockerfile`, `js`, `py`, ...).
const ALIASES: &[(&str, &[&str])] = &[
    ("bat", &["batch", "cmd"]),
    ("cpp", &["c++"]),
    ("csharp", &["cs", "c#"]),
    ("docker", &["dockerfile"]),
    ("groovy", &["gradle"]),
    ("html", &["htm"]),
    ("javascript", &["js"]),
    ("make", &["makefile"]),
    ("markdown", &["md"]),
    ("objective-c", &["objc", "objectivec"]),
    ("powershell", &["ps1"]),
    ("python", &["py"]),
    ("ruby", &["rb"]),
    ("rust", &["rs"]),
    ("shellscript", &["bash", "sh", "shell", "zsh"]),
    ("typescript", &["ts"]),
    ("yaml", &["yml"]),
];

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let subset = root.join("highlight-subset");
    let mut registry = Registry::default();
    registry.add_plain_grammar(&["txt", "text"])?;
    for id in GRAMMARS {
        registry.add_grammar_from_path(subset.join("grammars").join(format!("{id}.json")))?;
    }
    for (grammar, aliases) in ALIASES {
        for alias in *aliases {
            registry.add_alias(grammar, alias);
        }
    }
    for name in THEMES {
        registry.add_theme_from_path(subset.join("themes").join(format!("{name}.json")))?;
    }
    // dump() refuses a linked registry; Registry::load links on the runtime side.
    let dump = registry.dump()?;
    let out = root.join("highlight-subset.zst");
    fs::write(&out, &dump)?;
    println!(
        "{}: {} grammars (+plain), {} themes, {} bytes",
        out.display(),
        GRAMMARS.len(),
        THEMES.len(),
        dump.len()
    );
    Ok(())
}
