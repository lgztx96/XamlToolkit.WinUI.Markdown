use std::path::PathBuf;

use clap::Parser;

#[derive(Parser)]
#[command(about = "Compiles XAML to XBF with GenXbf.dll and a winmd metadata provider")]
struct Arguments {
    /// Component metadata that the XAML references.
    #[arg(long)]
    winmd: PathBuf,
    /// XAML source file.
    #[arg(long)]
    xaml: PathBuf,
    /// GenXbf.dll for the target architecture.
    #[arg(long)]
    genxbf: PathBuf,
    /// Output XBF file.
    #[arg(long)]
    out: PathBuf,
}

fn main() {
    let arguments = Arguments::parse();
    if let Err(error) = xbfgen::generate(
        &arguments.winmd,
        &arguments.xaml,
        &arguments.genxbf,
        &arguments.out,
    ) {
        eprintln!("xbfgen: {error}");
        std::process::exit(1);
    }
}
