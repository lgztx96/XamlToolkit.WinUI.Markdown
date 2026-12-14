//! Command line front end for the component's IDL -> winmd compiler.

use std::path::PathBuf;

use clap::Parser;

/// Compiles a WinRT component IDL into a `.winmd`, optionally with IntelliSense XML.
#[derive(Parser, Debug)]
#[command(name = "winmdgen", version, about)]
struct Args {
    /// Component IDL file(s). Without `--output`, several inputs generate docs only.
    #[arg(required = true)]
    inputs: Vec<PathBuf>,

    /// Output `.winmd` path; its file stem is the metadata assembly name.
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Reference winmd used to resolve external types (repeatable).
    #[arg(short = 'r', long = "reference", value_name = "WINMD")]
    references: Vec<PathBuf>,

    /// XML documentation output; without `--output` only the XML is written.
    #[arg(long, value_name = "FILE")]
    docs: Option<PathBuf>,

    /// Assembly name recorded in the documentation XML (defaults to the winmd/XML file stem).
    #[arg(long, value_name = "NAME")]
    docs_assembly: Option<String>,

    /// Member-ID type names: `csharp` or `winrt`.
    #[arg(long, value_name = "LANG", default_value = "csharp", value_parser = ["winrt", "csharp"])]
    docs_language: String,

    /// Include undocumented declarations as empty `<member />` entries in the XML.
    #[arg(long)]
    docs_all: bool,

    /// Print progress details on stderr.
    #[arg(short, long)]
    verbose: bool,
}

fn main() -> std::process::ExitCode {
    match run(Args::parse()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    let language = match args.docs_language.as_str() {
        "winrt" => winmdgen::docs::DocLanguage::Winrt,
        _ => winmdgen::docs::DocLanguage::Csharp,
    };
    let docs_options = winmdgen::docs::DocOptions {
        language,
        assembly_name: args.docs_assembly.clone(),
        include_undocumented: args.docs_all,
    };

    if args.output.is_none() {
        let docs = args
            .docs
            .as_deref()
            .ok_or("either --output or --docs is required")?;
        if !args.references.is_empty() {
            return Err("--reference requires --output".to_string());
        }
        if args.verbose {
            eprintln!("winmdgen: {} IDL -> {}", args.inputs.len(), docs.display());
        }
        winmdgen::generate_docs(&args.inputs, docs, &docs_options)?;
        println!("wrote {}", docs.display());
        return Ok(());
    }

    if args.inputs.is_empty() {
        return Err("at least one input IDL is required".to_string());
    }
    let output = args.output.as_deref().expect("checked above");
    if args.references.is_empty() {
        return Err("--reference is required".to_string());
    }
    if args.verbose {
        eprintln!(
            "winmdgen: {} IDL -> {} ({} reference winmd)",
            args.inputs.len(),
            output.display(),
            args.references.len()
        );
        if let Some(docs) = &args.docs {
            eprintln!("winmdgen: documentation -> {}", docs.display());
        }
    }
    if args.inputs.len() == 1 {
        winmdgen::generate_with_docs(
            &args.inputs[0],
            output,
            &args.references,
            args.docs.as_deref(),
            &docs_options,
        )?;
    } else {
        winmdgen::generate_many_with_docs(
            &args.inputs,
            output,
            &args.references,
            args.docs.as_deref(),
            &docs_options,
        )?;
    }
    println!("wrote {}", output.display());
    if let Some(docs) = &args.docs {
        println!("wrote {}", docs.display());
    }
    Ok(())
}
