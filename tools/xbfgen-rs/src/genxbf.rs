use std::ffi::{CString, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::com::Provider;
use crate::stream::Stream;

#[repr(C)]
struct TargetOsVersion {
    major: u16,
    minor: u16,
    build: u16,
    revision: u16,
}

type WriteFn = unsafe extern "system" fn(
    xaml_streams: *const *mut c_void,
    num_files: i32,
    checksums: *const *const u8,
    checksum_size: i32,
    provider: *mut c_void,
    target_version: *const TargetOsVersion,
    generation_flags: u32,
    xbf_streams: *const *mut c_void,
    error_code: *mut i32,
    error_file: *mut i32,
    error_line: *mut i32,
    error_column: *mut i32,
) -> i32;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(path: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}

pub fn write(xaml: &Path, genxbf: &Path, provider: &Provider, output: &Path) -> Result<(), String> {
    let xaml_bytes = std::fs::read(xaml)
        .map_err(|error| format!("cannot read `{}`: {error}", xaml.display()))?;
    let checksum = hex_sha256(&xaml_bytes);
    let checksum_c = CString::new(checksum).map_err(|_| "checksum contains a NUL")?;
    let checksums = [checksum_c.as_ptr() as *const u8];

    let input = Stream::new()?;
    input.write(&xaml_bytes)?;
    input.seek(0, 0)?;
    let output_stream = Stream::new()?;

    let module_path: Vec<u16> = genxbf
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let module = unsafe { LoadLibraryW(module_path.as_ptr()) };
    if module.is_null() {
        return Err(format!("cannot load `{}`", genxbf.display()));
    }
    let address = unsafe { GetProcAddress(module, c"Write".as_ptr().cast()) };
    if address.is_null() {
        unsafe {
            FreeLibrary(module);
        }
        return Err("`Write` is not exported by GenXbf.dll".to_string());
    }
    let write: WriteFn = unsafe { std::mem::transmute(address) };

    // The component's `TargetPlatformMinVersion`; GenXbf uses it to gate versioned
    // markup. SHA-256 is passed as 64 uppercase hex characters, the length GenXbf reads.
    let target = TargetOsVersion {
        major: 10,
        minor: 0,
        build: 17763,
        revision: 0,
    };
    let inputs = [input.as_raw()];
    let outputs = [output_stream.as_raw()];
    let mut error_code = 0;
    let mut error_file = 0;
    let mut error_line = 0;
    let mut error_column = 0;
    let result = unsafe {
        write(
            inputs.as_ptr(),
            1,
            checksums.as_ptr(),
            64,
            provider.as_raw(),
            &target,
            0,
            outputs.as_ptr(),
            &mut error_code,
            &mut error_file,
            &mut error_line,
            &mut error_column,
        )
    };
    unsafe {
        FreeLibrary(module);
    }
    if result != 0 || error_code != 0 {
        return Err(format!(
            "GenXbf.Write failed: result={result} error={error_code} file={error_file} line={error_line} column={error_column}"
        ));
    }

    let size = output_stream.size()? as usize;
    let mut bytes = vec![0u8; size];
    let read = output_stream.read(&mut bytes)?;
    bytes.truncate(read);
    std::fs::write(output, &bytes)
        .map_err(|error| format!("cannot write `{}`: {error}", output.display()))?;
    eprintln!("xbfgen: wrote {} ({} bytes)", output.display(), bytes.len());
    Ok(())
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02X}")).collect()
}
