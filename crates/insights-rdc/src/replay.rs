//! Dual-backend isolated RenderDoc replay runner with timeout and caching.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use insights_tools::{ToolKind, discover, is_executable};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cache;
use crate::header::{HeaderFingerprint, fingerprint_path};

pub const REPLAY_SCHEMA_VERSION: u32 = 1;
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const PROBE_TIMEOUT_SECS: u64 = 5;
const WORKER_SCRIPT: &str = include_str!("worker.py");

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplayBackend {
    Python { executable: PathBuf },
    QRenderDoc { executable: PathBuf },
}

impl ReplayBackend {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Python { .. } => "python",
            Self::QRenderDoc { .. } => "qrenderdoc",
        }
    }

    pub fn executable(&self) -> &Path {
        match self {
            Self::Python { executable } | Self::QRenderDoc { executable } => executable,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendStatus {
    pub available: bool,
    pub active: Option<ReplayBackend>,
    pub python: Option<PathBuf>,
    pub python_configured: bool,
    pub qrenderdoc: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct ReplayOptions {
    pub python: Option<PathBuf>,
    pub event: Option<u32>,
    pub use_cache: bool,
    pub include_timings: bool,
    pub include_counters: bool,
    pub timeout: Duration,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        let secs = env::var("INSIGHTS_RDC_REPLAY_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&s| s > 0)
            .unwrap_or(DEFAULT_TIMEOUT_SECS);
        Self {
            python: None,
            event: None,
            use_cache: true,
            include_timings: true,
            include_counters: true,
            timeout: Duration::from_secs(secs),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CounterDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReplayAction {
    pub event: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub flags: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub draw_index_count: u32,
    #[serde(default)]
    pub instances: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<[u32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub counters: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReplayCapture {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default)]
    pub timing_available: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub counters: Vec<CounterDefinition>,
    pub actions: Vec<ReplayAction>,
}

fn default_schema_version() -> u32 {
    REPLAY_SCHEMA_VERSION
}

/// Inspect available RenderDoc replay backends (for `insights doctor` and diagnostics).
pub fn backend_status() -> BackendStatus {
    let configured_python = discover(ToolKind::RenderDocPython).map(|t| t.executable);
    let python_configured = configured_python.is_some();
    let probed_python = configured_python
        .filter(|exe| python_has_renderdoc(exe))
        .or_else(probe_path_python);
    let qrenderdoc = discover(ToolKind::RenderDoc).map(|t| t.executable);
    let active = if let Some(exe) = probed_python.clone() {
        Some(ReplayBackend::Python { executable: exe })
    } else {
        qrenderdoc
            .clone()
            .map(|exe| ReplayBackend::QRenderDoc { executable: exe })
    };
    BackendStatus {
        available: active.is_some(),
        active,
        python: probed_python,
        python_configured,
        qrenderdoc,
    }
}

/// Discover the best available RenderDoc replay backend:
/// 1. Explicit `--python` override
/// 2. Configured `INSIGHTS_RENDERDOC_PYTHON` (env var or saved Settings override) that can `import renderdoc`
/// 3. Auto-probed Python on `PATH` that can `import renderdoc`
/// 4. Installed official `qrenderdoc` (`INSIGHTS_QRENDERDOC` / Settings / `PATH` / standard install dirs)
pub fn discover_backend(explicit_python: Option<&Path>) -> Result<Option<ReplayBackend>> {
    if let Some(exe) = explicit_python {
        ensure!(
            exe.is_absolute() && is_executable(exe),
            "expected absolute Python executable"
        );
        return Ok(Some(ReplayBackend::Python {
            executable: exe.to_path_buf(),
        }));
    }
    if let Some(tool) = discover(ToolKind::RenderDocPython)
        && python_has_renderdoc(&tool.executable)
    {
        return Ok(Some(ReplayBackend::Python {
            executable: tool.executable,
        }));
    }
    if let Some(exe) = probe_path_python() {
        return Ok(Some(ReplayBackend::Python { executable: exe }));
    }
    if let Some(tool) = discover(ToolKind::RenderDoc) {
        return Ok(Some(ReplayBackend::QRenderDoc {
            executable: tool.executable,
        }));
    }
    Ok(None)
}

fn probe_path_python() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    let path_var = env::var_os("PATH")?;
    let mut seen = Vec::new();
    for dir in env::split_paths(&path_var).filter(|p| p.is_absolute()) {
        for name in names {
            let candidate = dir.join(name);
            if !is_executable(&candidate) || seen.contains(&candidate) {
                continue;
            }
            seen.push(candidate.clone());
            if python_has_renderdoc(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn python_has_renderdoc(exe: &Path) -> bool {
    let mut cmd = Command::new(exe);
    cmd.env("PYTHONSAFEPATH", "1")
        .args(["-c", "import renderdoc"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(PROBE_TIMEOUT_SECS);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Replay an `.rdc` capture with default options (cache enabled, timings + standard counters).
pub fn replay_capture(path: &Path) -> Result<(ReplayCapture, HeaderFingerprint)> {
    replay_with_options(path, &ReplayOptions::default())
}

/// Replay an `.rdc` capture with explicit options.
pub fn replay_with_options(
    path: &Path,
    options: &ReplayOptions,
) -> Result<(ReplayCapture, HeaderFingerprint)> {
    let fingerprint = fingerprint_path(path)?;
    let cacheable = options.event.is_none() && options.include_timings;
    let key = cacheable.then(|| cache::cache_key(path, &fingerprint, options.include_counters));

    if options.use_cache
        && let Some(ref k) = key
        && let Some(cached) = cache::load(k)
    {
        return Ok((cached, fingerprint));
    }

    let backend = discover_backend(options.python.as_deref())?.context(
        "no RenderDoc replay backend found (install RenderDoc or set INSIGHTS_RENDERDOC_PYTHON)",
    )?;
    let capture = run_backend(&backend, path, options)?;

    if let Some(ref k) = key {
        cache::save(k, &capture);
    }

    Ok((capture, fingerprint))
}

fn run_backend(
    backend: &ReplayBackend,
    path: &Path,
    options: &ReplayOptions,
) -> Result<ReplayCapture> {
    let canonical = insights_tools::canonical_path(path)?;
    let temp_dir = tempfile::tempdir()?;
    let out_path = temp_dir.path().join("replay.json");
    let request = json!({
        "event": options.event,
        "timings": options.include_timings,
        "counters": options.include_counters,
    });

    let mut cmd = match backend {
        ReplayBackend::Python { executable } => {
            let mut c = Command::new(executable);
            c.env("PYTHONSAFEPATH", "1")
                .args(["-u", "-c", WORKER_SCRIPT, "--standalone"])
                .arg(&canonical)
                .arg(&out_path)
                .arg(request.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            c
        }
        ReplayBackend::QRenderDoc { executable } => {
            let script_path = temp_dir.path().join("worker.py");
            fs::write(&script_path, WORKER_SCRIPT)?;
            let mut c = Command::new(executable);
            c.arg("--python")
                .arg(&script_path)
                .env("ECHO_RDC_MODE", "qrenderdoc")
                .env("ECHO_RDC_FILE", &canonical)
                .env("ECHO_RDC_OUT", &out_path)
                .env("ECHO_RDC_REQ", request.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            // `--python` runs before the Qt UI opens, so offscreen Qt works headlessly on Linux.
            if cfg!(target_os = "linux") && env::var_os("QT_QPA_PLATFORM").is_none() {
                c.env("QT_QPA_PLATFORM", "offscreen");
            }
            c
        }
    };

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to launch {} replay backend", backend.label()))?;

    // Drain stderr continuously on a background thread so verbose Qt/RenderDoc
    // logging cannot fill the OS pipe buffer and deadlock the child process.
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            use std::io::Read;
            const MAX_STDERR_BYTES: usize = 64 * 1024;
            let mut captured = Vec::new();
            let mut chunk = [0_u8; 8192];
            let mut truncated = false;
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let remaining = MAX_STDERR_BYTES.saturating_sub(captured.len());
                        if remaining > 0 {
                            let take = n.min(remaining);
                            captured.extend_from_slice(&chunk[..take]);
                            if take < n {
                                truncated = true;
                            }
                        } else {
                            truncated = true;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let mut text = String::from_utf8_lossy(&captured).into_owned();
            if truncated {
                text.push_str("\n... [stderr truncated]");
            }
            text
        })
    });

    let status = wait_with_timeout(&mut child, options.timeout, &out_path)?;

    let stderr_text = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();

    if out_path.is_file() {
        let raw = fs::read(&out_path).context("failed to read RenderDoc replay output")?;
        let value: serde_json::Value =
            serde_json::from_slice(&raw).context("invalid RenderDoc replay JSON")?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            bail!("{error}");
        }
        let capture: ReplayCapture =
            serde_json::from_value(value).context("unexpected RenderDoc replay payload schema")?;
        return Ok(capture);
    }

    let detail = stderr_text.trim();
    if detail.is_empty() {
        bail!(
            "RenderDoc {} replay exited with {} without producing output",
            backend.label(),
            status
        );
    } else {
        bail!(
            "RenderDoc {} replay failed ({}): {}",
            backend.label(),
            status,
            detail
        );
    }
}

fn wait_with_timeout(
    child: &mut Child,
    timeout: Duration,
    out_path: &Path,
) -> Result<std::process::ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            if out_path.is_file() {
                bail!(
                    "RenderDoc replay produced output but process did not exit within {}s",
                    timeout.as_secs()
                );
            }
            bail!("RenderDoc replay timed out after {}s", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}
