//! Official Google Perfetto `trace_processor_shell` discovery and on-demand download.
//!
//! The official bootstrap manifest at `https://get.perfetto.dev/trace_processor` selects the
//! current package for the host platform and architecture.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::process::run_with_timeout;
use crate::{ToolKind, cache_dir, discover, is_executable};

/// Official Perfetto release selected by the latest bootstrap manifest.
pub const TRACE_PROCESSOR_VERSION: &str = "latest";

const DOWNLOAD_TIMEOUT_SECS: u64 = 300;

/// Official prebuilt release metadata for a single host platform/architecture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrebuiltSpec {
    pub version: &'static str,
    pub arch: &'static str,
    pub file_name: &'static str,
    pub url: &'static str,
}

/// Platform descriptors used to select the matching entry from Perfetto's latest manifest.
pub const PREBUILTS: &[PrebuiltSpec] = &[
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "linux-amd64",
        file_name: "trace_processor_shell",
        url: "https://get.perfetto.dev/trace_processor",
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "linux-arm64",
        file_name: "trace_processor_shell",
        url: "https://get.perfetto.dev/trace_processor",
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "windows-amd64",
        file_name: "trace_processor_shell.exe",
        url: "https://get.perfetto.dev/trace_processor",
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "mac-amd64",
        file_name: "trace_processor_shell",
        url: "https://get.perfetto.dev/trace_processor",
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "mac-arm64",
        file_name: "trace_processor_shell",
        url: "https://get.perfetto.dev/trace_processor",
    },
];

/// Return the official prebuilt descriptor matching the current OS and CPU architecture.
pub fn current_prebuilt() -> Option<&'static PrebuiltSpec> {
    let arch = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-amd64",
        ("linux", "aarch64") => "linux-arm64",
        ("windows", "x86_64") => "windows-amd64",
        ("macos", "x86_64") => "mac-amd64",
        ("macos", "aarch64") => "mac-arm64",
        _ => return None,
    };
    PREBUILTS.iter().find(|spec| spec.arch == arch)
}

/// Managed cache path where Echo Insights stores the downloaded prebuilt binary.
pub fn managed_install_path() -> Option<PathBuf> {
    let spec = current_prebuilt()?;
    let tools_dir = cache_dir()?.join("tools");
    let ext = if cfg!(windows) { ".exe" } else { "" };
    Some(tools_dir.join(format!("trace_processor_shell-{}{ext}", spec.arch)))
}

/// Error returned when a Perfetto trace is opened but `trace_processor_shell` is not installed yet.
#[derive(Clone, Debug)]
pub struct TraceProcessorMissing {
    pub spec: Option<PrebuiltSpec>,
    pub install_path: Option<PathBuf>,
}

impl TraceProcessorMissing {
    pub fn current() -> Self {
        Self {
            spec: current_prebuilt().copied(),
            install_path: managed_install_path(),
        }
    }
}

impl fmt::Display for TraceProcessorMissing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(spec) = &self.spec {
            write!(
                f,
                "Perfetto Trace Processor ({}) is required to open .pftrace files. \
                 Run `insights doctor --download-trace-processor` (or set INSIGHTS_TRACE_PROCESSOR) \
                 to download the latest official Apache-2.0 binary for {} from {}",
                spec.version, spec.arch, spec.url
            )
        } else {
            write!(
                f,
                "Perfetto Trace Processor (`trace_processor_shell`) was not found on PATH. \
                 Install it or set INSIGHTS_TRACE_PROCESSOR to its absolute path."
            )
        }
    }
}

impl std::error::Error for TraceProcessorMissing {}

/// Discover Echo Insights' managed `trace_processor_shell` binary.
pub(crate) fn discover_managed_binary() -> Option<PathBuf> {
    managed_install_path().filter(|managed| is_executable(managed))
}

/// Discover an installed `trace_processor_shell` binary in trusted locations:
/// 1. `INSIGHTS_TRACE_PROCESSOR` env var or saved Settings override.
/// 2. Desktop download in `bin/perfetto`, then the CLI's managed cache.
/// 3. `PATH` / standard system install directories.
pub fn discover_binary() -> Option<PathBuf> {
    discover(ToolKind::TraceProcessor).map(|inst| inst.executable)
}

/// Download the latest official `trace_processor_shell` binary for this host and atomically store it.
pub fn download_prebuilt() -> io::Result<PathBuf> {
    let spec = current_prebuilt().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "no official Perfetto prebuilt available for {}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        )
    })?;
    let dest = managed_install_path().ok_or_else(|| {
        io::Error::other("could not determine user cache directory for trace_processor_shell")
    })?;
    if is_executable(&dest) {
        return Ok(dest);
    }

    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::other("managed cache path has no parent directory"))?;
    fs::create_dir_all(parent)?;

    let temp_dir = tempfile::tempdir_in(parent)?;
    let staged = temp_dir.path().join(spec.file_name);
    fetch_latest_binary(spec, &staged)?;
    install_staged(&staged, &dest)?;
    Ok(dest)
}

pub(crate) fn fetch_latest_binary(spec: &PrebuiltSpec, staged: &Path) -> io::Result<()> {
    let manifest = tempfile::NamedTempFile::new()?;
    fetch(spec.url, manifest.path())?;
    let url = latest_binary_url(&fs::read_to_string(manifest.path())?, spec.arch)?;
    fetch(&url, staged)
}

fn latest_binary_url(manifest: &str, arch: &str) -> io::Result<String> {
    let entry = manifest
        .split("'arch':")
        .find(|entry| entry.contains(&format!("'{arch}'")))
        .ok_or_else(|| io::Error::other(format!("Perfetto manifest has no {arch} package")))?;
    let url = entry
        .split("'url':")
        .nth(1)
        .and_then(|value| value.split('\'').nth(1))
        .filter(|url| url.starts_with("https://commondatastorage.googleapis.com/"))
        .ok_or_else(|| {
            io::Error::other("Perfetto manifest contains no official HTTPS package URL")
        })?;
    Ok(url.to_owned())
}

pub(crate) fn fetch(url: &str, staged: &Path) -> io::Result<()> {
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl);
    cmd.args(["-q", "-fsSL", "--proto", "=https", "--retry", "2", "-o"])
        .arg(staged)
        .arg(url);

    let out = run_with_timeout(&mut cmd, Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))
        .map_err(|e| io::Error::other(format!("failed to download {url}: {e}")))?;
    if !out.status.success() {
        let stderr = out.stderr_lossy();
        return Err(io::Error::other(format!(
            "downloading {} failed ({}): {}",
            url,
            out.status,
            if stderr.is_empty() {
                "curl exited with error"
            } else {
                &stderr
            }
        )));
    }

    Ok(())
}

pub(crate) fn install_staged(staged: &Path, dest: &Path) -> io::Result<()> {
    if fs::metadata(staged)?.len() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "trace_processor_shell download is empty",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staged, fs::Permissions::from_mode(0o755))?;
    }
    crate::cache::promote_file(staged, dest)
}

/// Compute a SHA-256 digest for diagnostics. Downloads do not compare it with a pinned value.
pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    use sha2::Digest;
    let mut file = File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_file_hex_matches_known_digest() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("payload");
        fs::write(&file, b"abc").unwrap();
        assert_eq!(
            sha256_file_hex(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn latest_manifest_selects_requested_architecture() {
        let manifest = "'arch': 'linux-amd64', 'url': 'https://commondatastorage.googleapis.com/amd'\n'arch': 'linux-arm64', 'url': 'https://commondatastorage.googleapis.com/arm'";
        assert_eq!(
            latest_binary_url(manifest, "linux-arm64").unwrap(),
            "https://commondatastorage.googleapis.com/arm"
        );
    }

    #[test]
    fn install_staged_rejects_empty_and_accepts_non_empty() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let dest = dir.path().join("bin").join("trace_processor_shell");
        fs::write(&staged, b"").unwrap();
        let err = install_staged(&staged, &dest).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!dest.exists());

        fs::write(&staged, b"abc").unwrap();
        install_staged(&staged, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
    }
}
