//! Native `.tracy` trace ingestor backed by upstream `wolfpld/tracy` (`TracyWorker`).

mod builder;
mod ffi;
mod live;
#[cfg(test)]
mod tests;

use std::ffi::{c_char, c_void};
use std::path::Path;

use insights_model::TraceSession;
use thiserror::Error;

// Force Cargo to link `zstd-sys` required by TracyServer.
use zstd_sys as _;

use builder::Collector;
use ffi::{
    CallbackContext, callbacks, cstr_to_str, ffi_parse_error, insights_tracy_parse_file,
    insights_tracy_write_sample_file, path_to_cstring,
};
pub use live::{LiveLimits, stream_live};

/// Minimum `.tracy` file format version supported by the vendored `TracyWorker`.
pub const SUPPORTED_MIN_VERSION: &str = "0.11.0";
/// Maximum `.tracy` file format version supported by the vendored `TracyWorker`.
pub const SUPPORTED_MAX_VERSION: &str = "0.15.1";

#[derive(Debug, Error)]
pub enum TracyError {
    #[error("path contains interior NUL byte: {0}")]
    InvalidPath(String),
    #[error("unsupported Tracy file version: {0}")]
    VersionMismatch(String),
    #[error("failed to parse Tracy trace: {0}")]
    ParseFailed(String),
}

/// Parses a `.tracy` capture file on disk using upstream `tracy::Worker`.
pub fn parse_file(path: &Path) -> Result<TraceSession, TracyError> {
    let c_path = path_to_cstring(path)?;

    let mut context = CallbackContext {
        collector: Collector::new(),
        live: None,
    };
    let callbacks = callbacks(false);

    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        insights_tracy_parse_file(
            c_path.as_ptr(),
            &callbacks,
            (&mut context as *mut CallbackContext).cast::<c_void>(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != 0 {
        let msg = unsafe { cstr_to_str(err_buf.as_ptr()) };
        let detail = if msg.is_empty() {
            format!("TracyWorker returned error code {rc}")
        } else {
            msg.to_owned()
        };
        if matches!(rc, 5 | 6) {
            return Err(TracyError::VersionMismatch(detail));
        }
        return Err(TracyError::ParseFailed(detail));
    }

    Ok(context.collector.into_session())
}

/// Writes a valid Zstd-compressed sample `.tracy` capture file using upstream `tracy::Worker`
/// and `tracy::FileWrite` (intended for integration tests and CLI smoke tests).
pub fn write_sample_file(path: &Path) -> Result<(), TracyError> {
    let c_path = path_to_cstring(path)?;
    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        insights_tracy_write_sample_file(c_path.as_ptr(), err_buf.as_mut_ptr(), err_buf.len())
    };
    if rc != 0 {
        return Err(ffi_parse_error(&err_buf, || {
            format!("failed to write sample Tracy file (code {rc})")
        }));
    }
    Ok(())
}
