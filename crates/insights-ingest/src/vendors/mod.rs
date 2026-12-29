//! Transparent official-CLI conversion with file-fingerprint caching for vendor native captures.

mod jfr;
mod nsight;
mod pix;
mod presentmon;
mod tracy_csv;

#[cfg(test)]
pub(crate) mod tests;

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use insights_tools::cache::{self, FileFingerprint};
use insights_tools::process::{RunOutput, run_with_timeout};

pub use jfr::open_jfr;
pub use nsight::{open_ngfx_gputrace, open_nsys_rep};
pub use pix::open_pix_gpu_capture;
#[cfg(test)]
pub(crate) use pix::{duration_scale_from_header, parse_pix_event_list_csv};
pub use presentmon::open_presentmon_etl;
pub use tracy_csv::open_tracy_via_csvexport;

pub(crate) const CONVERTER_SCHEMA_VERSION: u32 = 1;
const DEFAULT_TIMEOUT_SECS: u64 = 180;

pub(crate) fn converter_timeout() -> Duration {
    let secs = env::var("INSIGHTS_CONVERTER_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&s| s > 0)
        .unwrap_or(DEFAULT_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

pub(crate) fn ensure_non_empty_file(path: &Path) -> Result<()> {
    let meta = path
        .metadata()
        .with_context(|| format!("missing capture {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() > 0,
        "missing or empty capture {}",
        path.display()
    );
    Ok(())
}

pub(crate) fn cache_key_for(
    capture_path: &Path,
    tool_exe: &Path,
    extension: &str,
) -> Result<String> {
    let fp = FileFingerprint::from_path(capture_path)?;
    let variant = cache::tool_variant(tool_exe);
    Ok(cache::cache_key(
        CONVERTER_SCHEMA_VERSION,
        capture_path,
        &fp,
        &variant,
        extension,
    ))
}

/// Run an external converter command, requiring exit success and surfacing stderr on failure.
pub(crate) fn run_converter(cmd: &mut Command, label: &str) -> Result<RunOutput> {
    let out = run_with_timeout(cmd, converter_timeout()).with_context(|| {
        format!(
            "running {label} via '{}'",
            cmd.get_program().to_string_lossy()
        )
    })?;
    if !out.status.success() {
        let stderr = out.stderr_lossy();
        bail!(
            "{label} failed ({}): {}",
            out.status,
            if stderr.is_empty() {
                "no error output"
            } else {
                &stderr
            }
        );
    }
    Ok(out)
}

/// Run an external converter and require a non-empty staged output file.
pub(crate) fn run_converter_to(cmd: &mut Command, staged: &Path, label: &str) -> Result<()> {
    run_converter(cmd, label)?;
    ensure!(
        staged.is_file() && staged.metadata().is_ok_and(|m| m.len() > 0),
        "{label} succeeded without producing a non-empty output file"
    );
    Ok(())
}

pub(crate) fn run_cached_json_cmd(
    tool_exe: &Path,
    args: &[&OsStr],
    cached: Option<&Path>,
    use_cache: bool,
    label: &str,
) -> Result<serde_json::Value> {
    if use_cache
        && let Some(cached_path) = cached
        && cached_path.is_file()
    {
        let bytes = fs::read(cached_path)
            .with_context(|| format!("read cached {label} JSON '{}'", cached_path.display()))?;
        return serde_json::from_slice(&bytes)
            .with_context(|| format!("parse cached {label} JSON '{}'", cached_path.display()));
    }

    let mut cmd = Command::new(tool_exe);
    cmd.args(args);
    let out = run_converter(&mut cmd, label)?;
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout)
        .with_context(|| format!("parse JSON output from {label}"))?;
    if use_cache && let Some(dest) = cached {
        let _ = cache::atomic_write_bytes(dest, &out.stdout);
    }
    Ok(parsed)
}
