pub mod com;
pub mod genxbf;
pub mod schema;
pub mod stream;

use std::path::Path;
use std::sync::Arc;

use schema::Schema;

/// Compiles one XAML file to XBF by calling `GenXbf.dll` with a metadata provider backed by
/// `winmd`.
pub fn generate(winmd: &Path, xaml: &Path, genxbf: &Path, output: &Path) -> Result<(), String> {
    let schema = Arc::new(Schema::new(winmd)?);
    let provider = com::Provider::new(Arc::clone(&schema));
    genxbf::write(xaml, genxbf, &provider, output)
}
