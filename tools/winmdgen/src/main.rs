//! Command line front end for the component's IDL -> winmd compiler.

use std::path::PathBuf;

use clap::Parser;

/// Compiles a WinRT component IDL into a `.winmd`.
#[derive(Parser, Debug)]
#[command(name = "winmdgen", version, about)]
struct Args {
    /// The component IDL file.
    input: PathBuf,

    /// Output `.winmd` path; its file stem is the metadata assembly name.
    #[arg(short, long, value_name = "FILE")]
    output: PathBuf,

    /// Reference winmd used to resolve external types (repeatable).
    #[arg(short = 'r', long = "reference", value_name = "WINMD", required = true)]
    references: Vec<PathBuf>,

    /// Print progress details on stderr.
    #[arg(short, long)]
    verbose: bool,
}

fn main() -> std::process::ExitCode {
    let args = Args::parse();

    if args.verbose {
        eprintln!(
            "winmdgen: {} -> {} ({} reference winmd)",
            args.input.display(),
            args.output.display(),
            args.references.len()
        );
    }

    match winmdgen::generate(&args.input, &args.output, &args.references) {
        Ok(()) => {
            println!("wrote {}", args.output.display());
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
