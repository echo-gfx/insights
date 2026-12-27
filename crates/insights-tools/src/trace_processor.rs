//! Perfetto uses the same verified suite installation in the desktop and CLI.
use crate::{
    ToolKind, cache_dir, discover,
    downloads::{self, Action, Scope, package_for},
    is_executable,
    process::CancelToken,
};
use std::{
    fmt, io,
    path::{Path, PathBuf},
};

pub const TRACE_PROCESSOR_VERSION: &str = "latest";

/// Official prebuilt release metadata for a single host platform/architecture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrebuiltSpec {
    pub version: &'static str,
    pub arch: &'static str,
    pub file_name: &'static str,
    pub url: &'static str,
    legacy_sha256: &'static str,
}

pub const PREBUILTS: &[PrebuiltSpec] = &[
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "linux-amd64",
        file_name: "trace_processor_shell",
        url: "https://github.com/google/perfetto/releases/latest",
        legacy_sha256: "57f1f64decc7be0b8251d9ad15e2917efbb737c0ca7b320ad3211a419f3f20cf",
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "linux-arm64",
        file_name: "trace_processor_shell",
        url: "https://github.com/google/perfetto/releases/latest",
        legacy_sha256: "eb0f338765532d24d7509f2551d5c7cb315f11e67bae3906cd4c9e87aa98f9cc",
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "windows-amd64",
        file_name: "trace_processor_shell.exe",
        url: "https://github.com/google/perfetto/releases/latest",
        legacy_sha256: "3227674c9abb7338a6e2480dc887b09bb0d9dc8fd7a4ec840c8684e747327f4e",
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "mac-amd64",
        file_name: "trace_processor_shell",
        url: "https://github.com/google/perfetto/releases/latest",
        legacy_sha256: "59d28b0a7b11db5851e16e4021abf78403f1b447328e9f90643494739bed9cea",
    },
    PrebuiltSpec {
        version: TRACE_PROCESSOR_VERSION,
        arch: "mac-arm64",
        file_name: "trace_processor_shell",
        url: "https://github.com/google/perfetto/releases/latest",
        legacy_sha256: "754ec17064748926fc4648b381e7f1987875d81d8a776366e4c0d85b170ae894",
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

pub fn managed_install_path() -> Option<PathBuf> {
    let package = package_for(ToolKind::TraceProcessor)?;
    Some(
        package
            .directory(Scope::User)
            .ok()?
            .join(current_prebuilt()?.file_name),
    )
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

/// Older CLI versions used two cache names. Neither path is owned by
/// the suite installer. Only use the known, verified v60.0 prebuilt.
pub(crate) fn discover_managed_binary() -> Option<PathBuf> {
    let spec = current_prebuilt()?;
    let root = cache_dir()?.join("tools");
    let ext = std::env::consts::EXE_SUFFIX;
    let short = &spec.legacy_sha256[..16];
    [
        format!("trace_processor_shell-v60.0-{short}{ext}"),
        format!("trace_processor_shell-{}{ext}", spec.arch),
    ]
    .into_iter()
    .map(|name| root.join(name))
    .find(|path| {
        is_executable(path) && sha256_file_hex(path).is_ok_and(|hash| hash == spec.legacy_sha256)
    })
}

pub fn discover_binary() -> Option<PathBuf> {
    discover(ToolKind::TraceProcessor).map(|inst| inst.executable)
}

pub fn download_prebuilt() -> io::Result<PathBuf> {
    install(Scope::User).map(|(path, _)| path)
}

pub fn install(scope: Scope) -> io::Result<(PathBuf, String)> {
    let package = package_for(ToolKind::TraceProcessor).ok_or(io::ErrorKind::Unsupported)?;
    package.apply(scope, Action::Install, &CancelToken::new())?;
    let instance = package
        .instance(scope)
        .filter(|i| i.healthy)
        .ok_or_else(|| io::Error::other("Incomplete Perfetto installation"))?;
    let spec = current_prebuilt().ok_or(io::ErrorKind::Unsupported)?;
    Ok((instance.directory.join(spec.file_name), instance.version))
}

pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    downloads::digest(path, &CancelToken::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_file_hex_matches_known_digest() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("payload");
        std::fs::write(&file, b"abc").unwrap();
        assert_eq!(
            sha256_file_hex(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
