//! Official Google Perfetto `trace_processor_shell` discovery, SHA-256 verification, and on-demand download.
//!
//! Prebuilt manifest entries are pinned directly to Google Perfetto's official release manifest
//! (`https://get.perfetto.dev/trace_processor`, Apache-2.0).

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::process::run_with_timeout;
use crate::{ToolKind, cache_dir, discover, is_executable};

/// Pinned official Perfetto Trace Processor release version.
pub const TRACE_PROCESSOR_VERSION: &str = "v60.0";

const DOWNLOAD_TIMEOUT_SECS: u64 = 300;

/// Official prebuilt release metadata for a single host platform/architecture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrebuiltSpec {
    pub version: &'static str,
    pub arch: &'static str,
    pub file_name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub file_size: u64,
}

/// Official Perfetto v60.0 prebuilts from `tools/release/roll-prebuilts v60.0`.
pub const PREBUILTS: &[PrebuiltSpec] = &[
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "linux-amd64",
        file_name: "trace_processor_shell",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/linux-amd64/trace_processor_shell",
        sha256: "57f1f64decc7be0b8251d9ad15e2917efbb737c0ca7b320ad3211a419f3f20cf",
        file_size: 15_955_800,
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "linux-arm64",
        file_name: "trace_processor_shell",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/linux-arm64/trace_processor_shell",
        sha256: "eb0f338765532d24d7509f2551d5c7cb315f11e67bae3906cd4c9e87aa98f9cc",
        file_size: 15_024_768,
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "windows-amd64",
        file_name: "trace_processor_shell.exe",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/windows-amd64/trace_processor_shell.exe",
        sha256: "3227674c9abb7338a6e2480dc887b09bb0d9dc8fd7a4ec840c8684e747327f4e",
        file_size: 16_110_080,
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "mac-amd64",
        file_name: "trace_processor_shell",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/mac-amd64/trace_processor_shell",
        sha256: "59d28b0a7b11db5851e16e4021abf78403f1b447328e9f90643494739bed9cea",
        file_size: 15_907_888,
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "mac-arm64",
        file_name: "trace_processor_shell",
        url: "https://commondatastorage.googleapis.com/perfetto-luci-artifacts/v60.0/mac-arm64/trace_processor_shell",
        sha256: "754ec17064748926fc4648b381e7f1987875d81d8a776366e4c0d85b170ae894",
        file_size: 14_460_232,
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

/// Managed cache path where Echo Insights stores the verified prebuilt binary.
pub fn managed_install_path() -> Option<PathBuf> {
    let spec = current_prebuilt()?;
    let tools_dir = cache_dir()?.join("tools");
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let short_sha = &spec.sha256[..16];
    Some(tools_dir.join(format!(
        "trace_processor_shell-{}-{short_sha}{ext}",
        spec.version
    )))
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
                 to download the official Apache-2.0 binary ({:.1} MB) from {}",
                spec.version,
                spec.file_size as f64 / (1024.0 * 1024.0),
                spec.url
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

/// Discover Echo Insights' SHA-256 verified managed `trace_processor_shell` binary.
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

/// Download the pinned official `trace_processor_shell` prebuilt binary, verify its exact SHA-256
/// digest, mark it executable, and atomically store it in Echo Insights' managed cache.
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
    if is_executable(&dest)
        && sha256_file_hex(&dest).is_ok_and(|digest| digest.eq_ignore_ascii_case(spec.sha256))
    {
        return Ok(dest);
    }

    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::other("managed cache path has no parent directory"))?;
    fs::create_dir_all(parent)?;

    let temp_dir = tempfile::tempdir_in(parent)?;
    let staged = temp_dir.path().join(spec.file_name);
    fetch(spec.url, &staged)?;
    verify_and_install_staged(&staged, &dest, spec.sha256)?;
    Ok(dest)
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

/// Verify `staged`'s SHA-256 against `expected_sha256`, mark executable on Unix, and atomically move to `dest`.
pub(crate) fn verify_and_install_staged(
    staged: &Path,
    dest: &Path,
    expected_sha256: &str,
) -> io::Result<()> {
    let actual = sha256_file_hex(staged)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        let _ = fs::remove_file(staged);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "SHA-256 mismatch for trace_processor_shell: expected {expected_sha256}, got {actual}"
            ),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staged, fs::Permissions::from_mode(0o755))?;
    }
    crate::cache::promote_file(staged, dest)
}

/// Compute lowercase hex SHA-256 of a file.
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
    fn verify_and_install_rejects_bad_digest_and_accepts_good_digest() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        let dest = dir.path().join("bin").join("trace_processor_shell");
        fs::write(&staged, b"abc").unwrap();

        let err = verify_and_install_staged(
            &staged,
            &dest,
            "0000000000000000000000000000000000000000000000000000000000000000",
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!dest.exists());

        fs::write(&staged, b"abc").unwrap();
        verify_and_install_staged(
            &staged,
            &dest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        )
        .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
    }
}
