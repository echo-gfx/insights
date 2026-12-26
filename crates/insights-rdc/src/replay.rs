//! Dual-backend isolated RenderDoc replay runner with timeout and caching.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use insights_tools::process::{
    CancelToken, RunError, run_with_output_file, run_with_timeout_and_cancel,
};
use insights_tools::{ToolKind, discover, is_executable};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cache;
use crate::header::{HeaderFingerprint, fingerprint_path};

pub const REPLAY_SCHEMA_VERSION: u32 = 1;
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const DEFAULT_OUTPUT_GRACE_SECS: u64 = 2;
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
    /// Grace window given to the worker to exit cleanly after `replay.json` is atomically written.
    pub output_grace: Duration,
    /// Optional cooperative cancellation token that terminates the replay process tree promptly.
    pub cancel: Option<CancelToken>,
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
            output_grace: Duration::from_secs(DEFAULT_OUTPUT_GRACE_SECS),
            cancel: None,
        }
    }
}

/// Returns `true` if `err` represents cooperative replay cancellation.
pub fn is_cancelled(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| matches!(cause.downcast_ref::<RunError>(), Some(RunError::Cancelled)))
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
        .filter(|exe| python_has_renderdoc(exe, None))
        .or_else(|| probe_path_python(None));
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
    discover_backend_with_cancel(explicit_python, None)
}

fn discover_backend_with_cancel(
    explicit_python: Option<&Path>,
    cancel: Option<&CancelToken>,
) -> Result<Option<ReplayBackend>> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(RunError::Cancelled.into());
    }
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
        && python_has_renderdoc(&tool.executable, cancel)
    {
        return Ok(Some(ReplayBackend::Python {
            executable: tool.executable,
        }));
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(RunError::Cancelled.into());
    }
    if let Some(exe) = probe_path_python(cancel) {
        return Ok(Some(ReplayBackend::Python { executable: exe }));
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(RunError::Cancelled.into());
    }
    if let Some(tool) = discover(ToolKind::RenderDoc) {
        return Ok(Some(ReplayBackend::QRenderDoc {
            executable: tool.executable,
        }));
    }
    Ok(None)
}

fn is_windows_app_alias(path: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("WindowsApps"))
    })
}

fn probe_path_python(cancel: Option<&CancelToken>) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    let path_var = env::var_os("PATH")?;
    let mut seen = Vec::new();
    for dir in env::split_paths(&path_var).filter(|p| p.is_absolute()) {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return None;
        }
        if is_windows_app_alias(&dir) {
            continue;
        }
        for name in names {
            let candidate = dir.join(name);
            if !is_executable(&candidate) || seen.contains(&candidate) {
                continue;
            }
            seen.push(candidate.clone());
            if python_has_renderdoc(&candidate, cancel) {
                return Some(candidate);
            }
        }
    }
    None
}

fn python_has_renderdoc(exe: &Path, cancel: Option<&CancelToken>) -> bool {
    let mut cmd = Command::new(exe);
    cmd.env("PYTHONSAFEPATH", "1")
        .args(["-c", "import renderdoc"]);
    matches!(
        run_with_timeout_and_cancel(&mut cmd, Duration::from_secs(PROBE_TIMEOUT_SECS), cancel),
        Ok(out) if out.status.success()
    )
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
    if options
        .cancel
        .as_ref()
        .is_some_and(CancelToken::is_cancelled)
    {
        return Err(RunError::Cancelled.into());
    }
    let fingerprint = fingerprint_path(path)?;
    let cacheable = options.event.is_none() && options.include_timings;
    let key = cacheable.then(|| cache::cache_key(path, &fingerprint, options.include_counters));

    if options.use_cache
        && let Some(ref k) = key
        && let Some(cached) = cache::load(k)
    {
        return Ok((cached, fingerprint));
    }

    let backend = discover_backend_with_cancel(options.python.as_deref(), options.cancel.as_ref())?
        .context(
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
    let stderr_path = temp_dir.path().join("stderr.log");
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
                .arg(request.to_string());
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
                .env("ECHO_RDC_REQ", request.to_string());
            // `--python` runs before the Qt UI opens, so offscreen Qt works headlessly on Linux.
            if cfg!(target_os = "linux") && env::var_os("QT_QPA_PLATFORM").is_none() {
                c.env("QT_QPA_PLATFORM", "offscreen");
            }
            c
        }
    };

    let run = match run_with_output_file(
        &mut cmd,
        &out_path,
        &stderr_path,
        options.timeout,
        options.output_grace,
        options.cancel.as_ref(),
    ) {
        Ok(run) => run,
        Err(RunError::Cancelled) => return Err(RunError::Cancelled.into()),
        Err(RunError::TimedOut(d)) => {
            bail!("RenderDoc replay timed out after {}s", d.as_secs())
        }
        Err(RunError::Spawn(err)) => {
            return Err(err)
                .with_context(|| format!("failed to launch {} replay backend", backend.label()));
        }
        Err(RunError::Io(err)) => {
            return Err(err)
                .with_context(|| format!("failed while waiting for {} replay", backend.label()));
        }
    };

    if run.output_ready {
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

    let status_desc = run
        .status
        .map_or_else(|| "terminated".to_owned(), |s| s.to_string());
    let detail = run.stderr.trim();
    if detail.is_empty() {
        bail!(
            "RenderDoc {} replay exited with {} without producing output",
            backend.label(),
            status_desc
        );
    } else {
        bail!(
            "RenderDoc {} replay failed ({}): {}",
            backend.label(),
            status_desc,
            detail
        );
    }
}
