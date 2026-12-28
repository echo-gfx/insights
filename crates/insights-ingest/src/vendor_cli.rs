//! Transparent official-CLI conversion with file-fingerprint caching for vendor native captures.
//!
//! Supported converters (only discovered from trusted install paths, `PATH`, or user settings —
//! never from capture directories or manifests):
//! - `.nsys-rep` via `nsys export --type=sqlite`
//! - `.utrace` via `UnrealInsights -OpenTraceFile=... -NoUI -AutoQuit -ExecOnAnalysisCompleteCmd=@=<rsp>`
//! - PIX GPU Capture (`.wpix` / `.pix3` non-SQLite) via `pixtool open-capture ... save-event-list ... --counters=*`
//! - Unsupported/future `.tracy` versions via `tracy-csvexport -u` / `-g`
//! - JVM `.jfr` recordings via `jfr print --json`
//! - Optional `.ngfx-gputrace` via subprocess-isolated `ngfx-trace` (`INSIGHTS_NGFX_TRACE`) with `viewer_only` fallback
//! - Windows `.etl` recordings via Intel PresentMon CLI (`PresentMon --etl_file ... --output_file ...`) with `viewer_only` fallback

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use csv::ReaderBuilder;
use insights_model::{AnnotationValue, RawAnnotation, SourceFormat, TraceSession, TrackDomain};
use insights_tools::cache::{self, FileFingerprint};
use insights_tools::process::{CancelToken, run_stdout_to_file, run_with_timeout};
use insights_tools::{ToolKind, canonical_path, discover};

use crate::events::{Events, ZoneRecord};
use crate::manifest::ManifestAssetKind;
use crate::tabular::{self, Columns};

const CONVERTER_SCHEMA_VERSION: u32 = 1;
const DEFAULT_TIMEOUT_SECS: u64 = 180;

pub(crate) fn converter_timeout() -> Duration {
    let secs = env::var("INSIGHTS_CONVERTER_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&s| s > 0)
        .unwrap_or(DEFAULT_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

fn ensure_non_empty_file(path: &Path) -> Result<()> {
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

fn cache_key_for(capture_path: &Path, tool_exe: &Path, extension: &str) -> Result<String> {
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

/// Open a JFR recording through the official `jfr print --json` exporter.
/// When the JDK CLI is unavailable, leave the recording available to JDK Mission Control.
pub fn open_jfr(
    path: &Path,
    use_cache: bool,
    cancel: Option<&CancelToken>,
) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::Jfr) else {
        return crate::viewer_only(
            path,
            SourceFormat::Jfr,
            "Open this recording in JDK Mission Control, or install the JDK `jfr` command and set INSIGHTS_JFR for timeline import.",
        );
    };

    let events = crate::jfr::EVENTS.join(",");
    let flags = ["print", "--json", "--stack-depth", "8", "--events", &events];
    let key = cache::cache_key(
        CONVERTER_SCHEMA_VERSION,
        path,
        &FileFingerprint::from_path(path)?,
        &cache::tool_variant_with(&tool.executable, flags.join(" ").as_bytes()),
        "json",
    );
    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let mut parsed = None;
    let artifact = cache::get_or_build_file::<anyhow::Error, _>(
        "jfr",
        Some("INSIGHTS_JFR_CACHE_DIR"),
        &key,
        "events.json",
        use_cache,
        |staged| {
            let mut command = Command::new(&tool.executable);
            let output = run_stdout_to_file(
                command.args(flags).arg(&capture),
                fs::File::create(staged)?,
                converter_timeout(),
                cancel,
            )
            .with_context(|| format!("running jfr print via '{}'", tool.executable.display()))?;
            ensure!(
                output.status.success(),
                "jfr print failed ({}): {}",
                output.status,
                output.stderr_lossy()
            );
            // A truncated or malformed export must never poison the cache.
            parsed = Some(crate::jfr::parse_file(staged, cancel)?);
            Ok(())
        },
    )?;
    match parsed {
        Some(session) => Ok(session),
        None => crate::jfr::parse_file(artifact.path(), cancel),
    }
}

fn os_arg(prefix: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(prefix);
    arg.push(path);
    arg
}

/// Run an external converter command, requiring exit success and surfacing stderr on failure.
fn run_converter(cmd: &mut Command, label: &str) -> Result<insights_tools::process::RunOutput> {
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
fn run_converter_to(cmd: &mut Command, staged: &Path, label: &str) -> Result<()> {
    run_converter(cmd, label)?;
    ensure!(
        staged.is_file() && staged.metadata().is_ok_and(|m| m.len() > 0),
        "{label} succeeded without producing a non-empty output file"
    );
    Ok(())
}

/// Open a `.nsys-rep` capture transparently via official `nsys export --type=sqlite` + disk cache.
/// Falls back to `viewer_only` when `nsys` is not installed.
pub fn open_nsys_rep(path: &Path, use_cache: bool) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::Nsys) else {
        return crate::viewer_only(
            path,
            SourceFormat::NsightSystems,
            "Open this native capture in Nsight Systems, or install the `nsys` CLI (`INSIGHTS_NSYS`) for automatic SQLite conversion.",
        );
    };

    let key = cache_key_for(path, &tool.executable, "sqlite")?;
    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let artifact = cache::get_or_build_file::<anyhow::Error, _>(
        "nsys",
        Some("INSIGHTS_NSYS_CACHE_DIR"),
        &key,
        "export.sqlite",
        use_cache,
        |staged| {
            let mut cmd = Command::new(&tool.executable);
            cmd.arg("export")
                .arg("--type=sqlite")
                .arg("--force-overwrite=true")
                .arg("--output")
                .arg(staged)
                .arg(&capture);
            run_converter_to(&mut cmd, staged, "nsys export")
        },
    )?;

    crate::sqlite::read_with_options(artifact.path(), ManifestAssetKind::NsightSystems, use_cache)
}

/// Open an Unreal `.utrace` capture transparently via headless `UnrealInsights` CSV export + cache.
/// Falls back to `viewer_only` when `UnrealInsights` is not installed.
pub fn open_utrace(path: &Path, use_cache: bool) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::Unreal) else {
        return crate::viewer_only(
            path,
            SourceFormat::Unreal,
            "Open this native capture in Unreal Insights, or configure `INSIGHTS_UNREAL` for automatic timing CSV export.",
        );
    };

    let key = cache_key_for(path, &tool.executable, "csv")?;
    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let artifact = cache::get_or_build_file::<anyhow::Error, _>(
        "utrace",
        Some("INSIGHTS_UTRACE_CACHE_DIR"),
        &key,
        "timing_events.csv",
        use_cache,
        |staged| {
            let rsp = staged
                .parent()
                .context("staged UnrealInsights CSV path has no parent")?
                .join("export.rsp");

            // Forward slashes avoid backslash-escaping edge cases inside UnrealInsights response files.
            let staged_str = staged
                .to_str()
                .context("UnrealInsights staging path must be valid UTF-8")?;
            let staged_rsp = staged_str.replace('\\', "/");
            ensure!(
                !staged_rsp.contains(['"', '\r', '\n']),
                "UnrealInsights staging path contains characters disallowed in .rsp files"
            );
            let rsp_body = format!(
                "TimingInsights.ExportTimingEvents \"{staged_rsp}\" -threads=\"*\" -timers=\"*\"\n"
            );
            fs::write(&rsp, rsp_body).context("write UnrealInsights export response file")?;

            let mut cmd = Command::new(&tool.executable);
            cmd.arg(os_arg("-OpenTraceFile=", &capture))
                .arg("-NoUI")
                .arg("-AutoQuit")
                .arg(os_arg("-ExecOnAnalysisCompleteCmd=@=", &rsp));
            run_converter_to(&mut cmd, staged, "UnrealInsights timing export")
        },
    )?;

    crate::tabular::csv(crate::input(artifact.path())?, &Columns::default())
}

/// Open a PIX GPU Capture (non-SQLite `.wpix` / `.pix3`) transparently via `pixtool.exe` + cache.
/// Falls back to `viewer_only` when `pixtool` is not installed.
pub fn open_pix_gpu_capture(path: &Path, use_cache: bool) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::PixTool) else {
        return crate::viewer_only(
            path,
            SourceFormat::Pix,
            "Open this native capture in PIX, or install PIX (`pixtool` / `INSIGHTS_PIXTOOL`) for automatic GPU event-list export.",
        );
    };

    let key = cache_key_for(path, &tool.executable, "csv")?;
    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let artifact = cache::get_or_build_file::<anyhow::Error, _>(
        "pix",
        Some("INSIGHTS_PIX_CACHE_DIR"),
        &key,
        "events.csv",
        use_cache,
        |staged| {
            let mut cmd = Command::new(&tool.executable);
            cmd.arg("open-capture")
                .arg(&capture)
                .arg("save-event-list")
                .arg(staged)
                .arg("--counters=*");
            run_converter_to(&mut cmd, staged, "pixtool save-event-list")
        },
    )?;

    parse_pix_event_list_csv(artifact.path())
}

fn run_tracy_csvexport_pass(
    tool_exe: &Path,
    capture: &Path,
    flag: &str,
    cached: Option<&Path>,
    use_cache: bool,
) -> Result<Vec<u8>> {
    if use_cache
        && let Some(cached_path) = cached
        && cached_path.is_file()
    {
        return fs::read(cached_path).with_context(|| {
            format!(
                "read cached tracy-csvexport output '{}'",
                cached_path.display()
            )
        });
    }

    let mut cmd = Command::new(tool_exe);
    cmd.arg(flag).arg(capture);
    let out = run_converter(&mut cmd, &format!("tracy-csvexport {flag}"))?;

    if use_cache && let Some(dest) = cached {
        let _ = cache::atomic_write_bytes(dest, &out.stdout);
    }
    Ok(out.stdout)
}

fn ingest_tracy_cpu_csv(events: &mut Events, bytes: &[u8]) -> Result<usize> {
    if bytes.is_empty() {
        return Ok(0);
    }
    let mut reader = ReaderBuilder::new().flexible(true).from_reader(bytes);
    let headers = reader.headers()?.clone();
    let norm: Vec<String> = headers.iter().map(tabular::key).collect();
    let Some(name_col) = tabular::column(&norm, &["name"]) else {
        return Ok(0);
    };
    let Some(start_col) = tabular::column(&norm, &["ns_since_start"]) else {
        return Ok(0);
    };
    let Some(dur_col) = tabular::column(&norm, &["exec_time_ns"]) else {
        return Ok(0);
    };
    let thread_col = tabular::column(&norm, &["thread"]);
    let file_col = tabular::column(&norm, &["src_file"]);
    let line_col = tabular::column(&norm, &["src_line"]);
    let text_col = tabular::column(&norm, &["value"]);

    let mut count = 0_usize;
    for row in reader.records() {
        let row = row?;
        let Some(start_ns) = row
            .get(start_col)
            .and_then(|v| v.trim().parse::<u64>().ok())
        else {
            continue;
        };
        let Some(dur_ns) = row.get(dur_col).and_then(|v| v.trim().parse::<u64>().ok()) else {
            continue;
        };
        if dur_ns == 0 {
            continue;
        }
        let name = row
            .get(name_col)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("<unnamed>");
        let raw_thread = thread_col
            .and_then(|i| row.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("CPU");
        let track_name = if raw_thread.chars().all(|c| c.is_ascii_digit()) {
            format!("Thread {raw_thread}")
        } else {
            raw_thread.to_owned()
        };

        let mut anns = Vec::new();
        if let Some(text) = text_col
            .and_then(|i| row.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let key_id = events.session.strings.intern("text");
            let val_id = events.session.strings.intern(text);
            anns.push(RawAnnotation {
                key_id,
                value: AnnotationValue::String(val_id),
            });
        }
        if let Some(file) = file_col
            .and_then(|i| row.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let line = line_col
                .and_then(|i| row.get(i))
                .and_then(|v| v.trim().parse::<u32>().ok())
                .unwrap_or(0);
            let loc = if line > 0 {
                format!("{file}:{line}")
            } else {
                file.to_owned()
            };
            let key_id = events.session.strings.intern("source");
            let val_id = events.session.strings.intern(loc);
            anns.push(RawAnnotation {
                key_id,
                value: AnnotationValue::String(val_id),
            });
        }

        events.zone(ZoneRecord {
            domain: TrackDomain::Cpu,
            track: &track_name,
            name,
            category: "tracy.cpu",
            start: start_ns,
            end: start_ns.saturating_add(dur_ns),
            key: None,
            annotations: anns,
        });
        count += 1;
    }
    Ok(count)
}

fn ingest_tracy_gpu_csv(events: &mut Events, bytes: &[u8]) -> Result<usize> {
    if bytes.is_empty() {
        return Ok(0);
    }
    let mut reader = ReaderBuilder::new().flexible(true).from_reader(bytes);
    let headers = reader.headers()?.clone();
    let norm: Vec<String> = headers.iter().map(tabular::key).collect();
    let Some(name_col) = tabular::column(&norm, &["name"]) else {
        return Ok(0);
    };
    let Some(start_col) = tabular::column(&norm, &["Time from start of program"]) else {
        return Ok(0);
    };
    let Some(dur_col) = tabular::column(&norm, &["GPU execution time"]) else {
        return Ok(0);
    };
    let file_col = tabular::column(&norm, &["src_file"]);

    let mut count = 0_usize;
    for row in reader.records() {
        let row = row?;
        let Some(start_ns) = row
            .get(start_col)
            .and_then(|v| v.trim().parse::<u64>().ok())
        else {
            continue;
        };
        let Some(dur_ns) = row.get(dur_col).and_then(|v| v.trim().parse::<u64>().ok()) else {
            continue;
        };
        if dur_ns == 0 {
            continue;
        }
        let name = row
            .get(name_col)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("<unnamed gpu>");

        let mut anns = Vec::new();
        if let Some(file) = file_col
            .and_then(|i| row.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let key_id = events.session.strings.intern("source");
            let val_id = events.session.strings.intern(file);
            anns.push(RawAnnotation {
                key_id,
                value: AnnotationValue::String(val_id),
            });
        }

        events.zone(ZoneRecord {
            domain: TrackDomain::Gpu,
            track: "GPU",
            name,
            category: "tracy.gpu",
            start: start_ns,
            end: start_ns.saturating_add(dur_ns),
            key: None,
            annotations: anns,
        });
        count += 1;
    }
    Ok(count)
}

/// Transparent fallback for `.tracy` captures whose version is outside the vendored native
/// `TracyWorker` range, delegating to an installed `tracy-csvexport` (`INSIGHTS_TRACY_EXPORT`)
/// with file-fingerprint caching.
pub fn open_tracy_via_csvexport(
    path: &Path,
    use_cache: bool,
    native_err: &str,
) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::TracyExport) else {
        bail!(
            "{native_err}. Native Tracy reader supports {}–{}; install `tracy-csvexport` (`INSIGHTS_TRACY_EXPORT`) from a matching Tracy release for automatic fallback, or import `tracy-csvexport -u`/`-g` CSV",
            insights_tracy::SUPPORTED_MIN_VERSION,
            insights_tracy::SUPPORTED_MAX_VERSION,
        );
    };

    let fp = FileFingerprint::from_path(path)?;
    let cpu_variant = cache::tool_variant_with(&tool.executable, b"cpu");
    let gpu_variant = cache::tool_variant_with(&tool.executable, b"gpu");
    let cpu_key = cache::cache_key(CONVERTER_SCHEMA_VERSION, path, &fp, &cpu_variant, "csv");
    let gpu_key = cache::cache_key(CONVERTER_SCHEMA_VERSION, path, &fp, &gpu_variant, "csv");
    let cpu_cache = cache::entry_path("tracy", Some("INSIGHTS_TRACY_CACHE_DIR"), &cpu_key);
    let gpu_cache = cache::entry_path("tracy", Some("INSIGHTS_TRACY_CACHE_DIR"), &gpu_key);

    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let cpu_csv = run_tracy_csvexport_pass(
        &tool.executable,
        &capture,
        "-u",
        cpu_cache.as_deref(),
        use_cache,
    )
    .with_context(|| format!("{native_err}; tracy-csvexport fallback failed"))?;
    let gpu_csv = run_tracy_csvexport_pass(
        &tool.executable,
        &capture,
        "-g",
        gpu_cache.as_deref(),
        use_cache,
    )
    .unwrap_or_default();

    let mut events = Events::new(SourceFormat::Tracy);
    let cpu_count = ingest_tracy_cpu_csv(&mut events, &cpu_csv)?;
    let gpu_count = ingest_tracy_gpu_csv(&mut events, &gpu_csv)?;
    ensure!(
        cpu_count + gpu_count > 0,
        "tracy-csvexport produced no timed CPU or GPU zones for '{}'",
        path.display()
    );
    events.session.warnings.push(format!(
        "Decoded via `tracy-csvexport` fallback ({native_err}; native reader supports {}–{}).",
        insights_tracy::SUPPORTED_MIN_VERSION,
        insights_tracy::SUPPORTED_MAX_VERSION,
    ));
    events.finish()
}

fn run_cached_json_cmd(
    tool_exe: &Path,
    args: &[&std::ffi::OsStr],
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

/// Open an NVIDIA Nsight Graphics `.ngfx-gputrace` capture via an optional subprocess-isolated
/// `ngfx-trace` CLI (`INSIGHTS_NGFX_TRACE`) + disk cache. Falls back cleanly to `viewer_only`
/// when `ngfx-trace` is not installed.
pub fn open_ngfx_gputrace(path: &Path, use_cache: bool) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::NsightTrace) else {
        return crate::viewer_only(
            path,
            SourceFormat::NsightGraphics,
            "Open this native capture in Nsight Graphics, or install `ngfx-trace` (`INSIGHTS_NGFX_TRACE`) for subprocess-isolated timeline decoding.",
        );
    };

    let fp = FileFingerprint::from_path(path)?;
    let entry = |tag: &[u8]| {
        let variant = cache::tool_variant_with(&tool.executable, tag);
        let key = cache::cache_key(CONVERTER_SCHEMA_VERSION, path, &fp, &variant, "json");
        cache::entry_path("ngfx", Some("INSIGHTS_NGFX_CACHE_DIR"), &key)
    };
    let timeline_cache = entry(b"timeline:");
    let scopes_cache = entry(b"scopes:");
    let quality_cache = entry(b"quality:");

    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let capture_os = capture.as_os_str();
    let timeline = run_cached_json_cmd(
        &tool.executable,
        &[
            std::ffi::OsStr::new("timeline"),
            capture_os,
            std::ffi::OsStr::new("--min-gap-ns"),
            std::ffi::OsStr::new("0"),
        ],
        timeline_cache.as_deref(),
        use_cache,
        "ngfx-trace timeline",
    )?;
    let scopes = run_cached_json_cmd(
        &tool.executable,
        &[
            std::ffi::OsStr::new("scopes"),
            capture_os,
            std::ffi::OsStr::new("debug-group"),
            std::ffi::OsStr::new("--limit"),
            std::ffi::OsStr::new("10000"),
        ],
        scopes_cache.as_deref(),
        use_cache,
        "ngfx-trace scopes",
    )
    .ok();
    let quality = run_cached_json_cmd(
        &tool.executable,
        &[std::ffi::OsStr::new("quality"), capture_os],
        quality_cache.as_deref(),
        use_cache,
        "ngfx-trace quality",
    )
    .ok();

    let mut events = Events::new(SourceFormat::NsightGraphics);
    events.session.device.vendor = Some("NVIDIA".into());
    if let Some(q) = &quality {
        let str_at = |keys: &[&str]| -> Option<String> {
            let mut cur = q;
            for k in keys {
                cur = cur.get(*k)?;
            }
            cur.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        events.session.device.name = str_at(&["gpu"])
            .or_else(|| str_at(&["device"]))
            .or_else(|| str_at(&["environment", "gpu"]))
            .or_else(|| str_at(&["identity", "gpu"]));
        events.session.device.backend = str_at(&["api"])
            .or_else(|| str_at(&["environment", "api"]))
            .or_else(|| str_at(&["identity", "api"]));
    }

    let mut zone_count = 0_usize;
    if let Some(lanes) = timeline.get("lanes").and_then(|v| v.as_array()) {
        for lane in lanes {
            let dev = lane
                .get("device_index")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let queue = lane
                .get("queue_index")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let stream = lane
                .get("stream_index")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let track_name = if dev == 0 {
                format!("GPU Queue {queue} Stream {stream}")
            } else {
                format!("GPU{dev} Queue {queue} Stream {stream}")
            };
            let Some(intervals) = lane.get("intervals").and_then(|v| v.as_array()) else {
                continue;
            };
            for iv in intervals {
                let (Some(start), Some(end)) = (
                    iv.get("start_ns").and_then(|v| v.as_u64()),
                    iv.get("end_ns").and_then(|v| v.as_u64()),
                ) else {
                    continue;
                };
                if end <= start {
                    continue;
                }
                let bucket = iv.get("bucket_index").and_then(|v| v.as_u64());
                let first_call = iv.get("first_call_index").and_then(|v| v.as_u64());
                let next_call = iv.get("next_call_index").and_then(|v| v.as_u64());
                let name = match (bucket, first_call, next_call) {
                    (Some(b), Some(a), Some(c)) if c > a => format!("Bucket #{b} (calls {a}..{c})"),
                    (Some(b), _, _) => format!("Bucket #{b}"),
                    _ => "GPU Work".to_owned(),
                };
                events.zone(ZoneRecord {
                    domain: TrackDomain::Gpu,
                    track: &track_name,
                    name: &name,
                    category: "ngfx.gpu",
                    start,
                    end,
                    key: first_call,
                    annotations: Vec::new(),
                });
                zone_count += 1;
            }
        }
    }

    if let Some(items) = scopes
        .as_ref()
        .and_then(|v| v.get("items"))
        .and_then(|v| v.as_array())
    {
        for item in items {
            let (Some(start), Some(end)) = (
                item.get("start_ns").and_then(|v| v.as_u64()),
                item.get("end_ns").and_then(|v| v.as_u64()),
            ) else {
                continue;
            };
            if end <= start {
                continue;
            }
            let label = item
                .get("label")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Debug Group");
            let call_start = item.get("call_start").and_then(|v| v.as_u64());
            events.zone(ZoneRecord {
                domain: TrackDomain::Gpu,
                track: "Debug Groups",
                name: label,
                category: "ngfx.debug_group",
                start,
                end,
                key: call_start,
                annotations: Vec::new(),
            });
            zone_count += 1;
        }
    }

    if let Some(frames) = timeline.get("frames").and_then(|v| v.as_array()) {
        let mut seen = std::collections::HashSet::new();
        for (i, frame) in frames.iter().enumerate() {
            let (Some(start), Some(end)) = (
                frame.get("start_ns").and_then(|v| v.as_u64()),
                frame.get("end_ns").and_then(|v| v.as_u64()),
            ) else {
                continue;
            };
            if end <= start {
                continue;
            }
            let idx = frame
                .get("index")
                .and_then(|v| v.as_u64())
                .unwrap_or(i as u64);
            if seen.insert(idx) {
                events.frame(idx, start, end);
            }
        }
        if !seen.is_empty() {
            events.session.metadata.frame_source = Some("ngfx_gpu_trace".into());
        }
    }

    ensure!(
        zone_count > 0 || !events.session.frames.is_empty(),
        "ngfx-trace produced no timed GPU lanes, debug groups, or frames for '{}'",
        path.display()
    );
    events.finish()
}

fn has_unit_token(lower: &str, unit: &str) -> bool {
    let trimmed = lower.trim();
    if trimmed == unit {
        return true;
    }
    if trimmed.contains(&format!("({unit})")) || trimmed.contains(&format!("[{unit}]")) {
        return true;
    }
    trimmed
        .strip_suffix(unit)
        .is_some_and(|prefix| prefix.ends_with(|c: char| !c.is_ascii_alphabetic()))
}

fn duration_scale_from_header(raw: &str) -> f64 {
    let lower = raw.to_ascii_lowercase();
    if has_unit_token(&lower, "ns") {
        1.0
    } else if has_unit_token(&lower, "us") || has_unit_token(&lower, "µs") {
        1_000.0
    } else if has_unit_token(&lower, "ms") {
        1_000_000.0
    } else if has_unit_token(&lower, "s") {
        1_000_000_000.0
    } else {
        // PIX `Duration` / `Execution Duration` is in nanoseconds by default.
        1.0
    }
}

/// Parse CSV emitted by `pixtool open-capture <file> save-event-list <out.csv> --counters=*`.
pub(crate) fn parse_pix_event_list_csv(path: &Path) -> Result<TraceSession> {
    let mut reader = ReaderBuilder::new()
        .flexible(true)
        .from_path(path)
        .with_context(|| format!("open PIX event list CSV '{}'", path.display()))?;
    let headers = reader.headers()?.clone();
    let norm: Vec<String> = headers.iter().map(tabular::key).collect();

    let name_col = tabular::column(&norm, &["Name", "Event", "Event Name", "EventName", "Call"]);
    let dur_col = tabular::column(
        &norm,
        &[
            "Duration (ns)",
            "Duration (us)",
            "Duration (ms)",
            "Execution Duration (ns)",
            "Execution Duration",
            "GPU Duration (ns)",
            "GPU Duration",
            "Duration",
            "Time (ns)",
            "Time (ms)",
        ],
    )
    .context("PIX event list CSV missing a Duration column")?;
    let start_col = tabular::column(
        &norm,
        &[
            "Start Time (ns)",
            "Start Time",
            "StartTime",
            "BeginTimestamp",
            "Timestamp",
        ],
    );
    let queue_col = tabular::column(&norm, &["Queue", "Command Queue", "CommandQueue", "Track"]);
    let eid_col = tabular::column(&norm, &["Event ID", "EventID", "EID", "ID"]);

    let dur_scale = duration_scale_from_header(&headers[dur_col]);
    let start_scale = start_col.map_or(1.0, |i| duration_scale_from_header(&headers[i]));

    let structural: [Option<usize>; 5] = [name_col, Some(dur_col), start_col, queue_col, eid_col];
    let counter_cols: Vec<(usize, String)> = headers
        .iter()
        .enumerate()
        .filter(|(i, _)| !structural.contains(&Some(*i)))
        .map(|(i, h)| (i, h.trim().to_owned()))
        .filter(|(_, h)| !h.is_empty())
        .collect();

    let mut events = Events::new(SourceFormat::Pix);
    events.session.device.backend = Some("D3D12".into());
    if start_col.is_none() {
        events.session.warnings.push(
            "PIX GPU Capture event-list durations are sequential per-event timings rather than overlapping hardware queue timelines.".into(),
        );
    }

    let mut cursor_ns = 0_u64;

    for row in reader.records() {
        let row = row?;
        let Some(dur_raw) = row.get(dur_col).map(str::trim) else {
            continue;
        };
        let Ok(dur_val) = dur_raw.parse::<f64>() else {
            continue;
        };
        if !dur_val.is_finite() || dur_val <= 0.0 {
            continue;
        }
        let dur_ns = (dur_val * dur_scale).round().max(1.0) as u64;
        let start_ns = if let Some(sc) = start_col
            && let Some(raw) = row.get(sc).map(str::trim)
            && let Ok(v) = raw.parse::<f64>()
            && v.is_finite()
            && v >= 0.0
        {
            (v * start_scale).round() as u64
        } else {
            let s = cursor_ns;
            cursor_ns = cursor_ns.saturating_add(dur_ns);
            s
        };
        let end_ns = start_ns.saturating_add(dur_ns);
        let eid = eid_col
            .and_then(|i| row.get(i))
            .and_then(|v| v.trim().parse::<u64>().ok());
        let name = name_col
            .and_then(|i| row.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| eid.map(|id| format!("Event #{id}")))
            .unwrap_or_else(|| "PIX Event".to_owned());
        let track = queue_col
            .and_then(|i| row.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("GPU Queue");

        events.zone(ZoneRecord {
            domain: TrackDomain::Gpu,
            track,
            name: &name,
            category: "pix.gpu",
            start: start_ns,
            end: end_ns,
            key: eid,
            annotations: vec![],
        });

        for (col_idx, col_name) in &counter_cols {
            if let Some(raw) = row.get(*col_idx).map(str::trim)
                && let Ok(v) = raw.parse::<f64>()
                && v.is_finite()
            {
                events.counter(col_name, None, start_ns, v);
            }
        }
    }

    events
        .finish()
        .context("PIX event list CSV contained no timed GPU events")
}

/// Open a Windows `.etl` recording transparently via Intel PresentMon CLI (`--etl_file`) + disk cache.
/// Falls back to `viewer_only` when PresentMon is not installed.
pub fn open_presentmon_etl(
    path: &Path,
    use_cache: bool,
    columns: &Columns,
) -> Result<TraceSession> {
    ensure_non_empty_file(path)?;
    let Some(tool) = discover(ToolKind::PresentMon) else {
        return crate::viewer_only(
            path,
            SourceFormat::PresentMon,
            "Install Intel PresentMon (or set INSIGHTS_PRESENTMON) to convert .etl recordings into frame-pacing timelines, or import an exported PresentMon CSV.",
        );
    };

    let key = cache_key_for(path, &tool.executable, "csv")?;
    let capture = canonical_path(path).unwrap_or_else(|_| path.to_path_buf());
    let artifact = cache::get_or_build_file::<anyhow::Error, _>(
        "etl",
        Some("INSIGHTS_ETL_CACHE_DIR"),
        &key,
        "presentmon.csv",
        use_cache,
        |staged| {
            let mut cmd = Command::new(&tool.executable);
            cmd.arg("--etl_file")
                .arg(&capture)
                .arg("--output_file")
                .arg(staged);
            run_converter_to(&mut cmd, staged, "PresentMon ETL conversion")
        },
    )?;

    crate::tabular::csv(crate::input(artifact.path())?, columns)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::Mutex;

    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    pub(crate) struct EnvGuard {
        saved: Vec<(String, Option<OsString>)>,
    }

    impl EnvGuard {
        pub(crate) fn new() -> Self {
            Self { saved: Vec::new() }
        }

        pub(crate) fn set(&mut self, key: &str, val: impl AsRef<std::ffi::OsStr>) {
            self.saved.push((key.to_owned(), env::var_os(key)));
            // SAFETY: callers hold ENV_LOCK for the lifetime of EnvGuard.
            unsafe { env::set_var(key, val) };
        }

        pub(crate) fn remove(&mut self, key: &str) {
            self.saved.push((key.to_owned(), env::var_os(key)));
            // SAFETY: callers hold ENV_LOCK for the lifetime of EnvGuard.
            unsafe { env::remove_var(key) };
        }

        /// Isolate tool and DLL discovery from host installations (PATH, ProgramFiles, config/cache dirs).
        pub(crate) fn isolate_tool_discovery(&mut self) {
            for key in [
                "INSIGHTS_PIX_STORAGE",
                "INSIGHTS_PIX",
                "INSIGHTS_PIXTOOL",
                "PATH",
                "ProgramFiles",
                "APPDATA",
                "LOCALAPPDATA",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "HOME",
            ] {
                self.remove(key);
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, prev) in self.saved.drain(..).rev() {
                // SAFETY: callers hold ENV_LOCK for the lifetime of EnvGuard.
                unsafe {
                    match prev {
                        Some(v) => env::set_var(&key, v),
                        None => env::remove_var(&key),
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    fn write_executable_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn nsys_rep_converts_via_official_cli_and_caches_result() {
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("capture.nsys-rep");
        fs::write(&capture, b"fake-nsys-rep-binary-payload").unwrap();

        // Build a real SQLite template that our mock `nsys` script copies to `--output`.
        let template_db = dir.path().join("template.sqlite");
        let conn = rusqlite::Connection::open(&template_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE StringIds(id INTEGER, value TEXT);
             INSERT INTO StringIds VALUES(1, 'vkQueueSubmit'), (2, 'GBufferPass');
             CREATE TABLE VULKAN_API(start INTEGER, end INTEGER, nameId INTEGER, globalTid INTEGER, correlationId INTEGER);
             INSERT INTO VULKAN_API VALUES(1000, 1500, 1, 7, 42);
             CREATE TABLE VULKAN_WORKLOAD(start INTEGER, end INTEGER, nameId INTEGER, gpu INTEGER, correlationId INTEGER);
             INSERT INTO VULKAN_WORKLOAD VALUES(2000, 5000, 2, 0, 42);",
        )
        .unwrap();
        drop(conn);

        let calls_log = dir.path().join("nsys_calls.log");
        let mock_nsys = dir.path().join("nsys");
        write_executable_script(
            &mock_nsys,
            &format!(
                "#!/bin/sh\n\
                 echo called >> \"{}\"\n\
                 out=\"\"\n\
                 while [ $# -gt 0 ]; do\n\
                   if [ \"$1\" = \"--output\" ]; then out=\"$2\"; shift 2; continue; fi\n\
                   shift\n\
                 done\n\
                 cp \"{}\" \"$out\"\n",
                calls_log.display(),
                template_db.display()
            ),
        );

        let cache_dir = dir.path().join("cache");
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_NSYS", &mock_nsys);
        guard.set("INSIGHTS_NSYS_CACHE_DIR", &cache_dir);

        let first = crate::open(&capture).unwrap().session;
        assert_eq!(first.source_format, SourceFormat::NsightSystems);
        assert_eq!(first.total_slice_count(), 2);
        assert_eq!(first.flows.len(), 1);

        // Second open must hit the disk cache without invoking mock `nsys` again.
        let second = crate::open(&capture).unwrap().session;
        assert_eq!(second.total_slice_count(), 2);
        let call_count = fs::read_to_string(&calls_log).unwrap().lines().count();
        assert_eq!(call_count, 1);

        // `--no-cache` must bypass cache and invoke `nsys` a second time.
        let third = crate::open_with_options(
            &capture,
            crate::OpenOptions {
                no_cache: true,
                ..crate::OpenOptions::default()
            },
        )
        .unwrap()
        .session;
        assert_eq!(third.total_slice_count(), 2);
        let call_count = fs::read_to_string(&calls_log).unwrap().lines().count();
        assert_eq!(call_count, 2);
    }

    #[cfg(unix)]
    #[test]
    fn jfr_converts_via_official_cli_caches_result_and_falls_back_when_missing() {
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("profile.jfr");
        fs::write(&capture, b"fake-jfr-recording").unwrap();

        let export = dir.path().join("events.json");
        fs::write(
            &export,
            r#"{"recording":{"events":[{"type":"jdk.GarbageCollection","values":{"startTime":"2025-01-02T03:04:05Z","duration":"PT0.001S","eventThread":{"javaThreadId":0,"osName":"VM Thread"},"name":"G1New"}}]}}"#,
        )
        .unwrap();
        let calls_log = dir.path().join("jfr_calls.log");
        let mock_jfr = dir.path().join("jfr");
        write_executable_script(
            &mock_jfr,
            &format!(
                "#!/bin/sh\necho called >> \"{}\"\ncat \"{}\"\n",
                calls_log.display(),
                export.display()
            ),
        );

        let cache_dir = dir.path().join("cache");
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_JFR", &mock_jfr);
        guard.set("INSIGHTS_JFR_CACHE_DIR", &cache_dir);

        let first = crate::open(&capture).unwrap().session;
        assert_eq!(first.source_format, SourceFormat::Jfr);
        assert_eq!(first.total_slice_count(), 1);
        assert_eq!(first.metadata.clock_id.as_deref(), Some("unix_realtime"));

        let second = crate::open(&capture).unwrap().session;
        assert_eq!(second.total_slice_count(), 1);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);

        let third = crate::open_with_options(
            &capture,
            crate::OpenOptions {
                no_cache: true,
                ..crate::OpenOptions::default()
            },
        )
        .unwrap()
        .session;
        assert_eq!(third.total_slice_count(), 1);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 2);

        guard.set("INSIGHTS_JFR", dir.path().join("missing-jfr"));
        guard.remove("PATH");
        let fallback = crate::open(&capture).unwrap().session;
        assert_eq!(fallback.source_format, SourceFormat::Jfr);
        assert!(fallback.tracks.is_empty());
        assert!(fallback.warnings[0].contains("JDK Mission Control"));
    }

    #[cfg(unix)]
    #[test]
    fn invalid_failed_and_cancelled_jfr_exports_are_never_published() {
        use std::thread;
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("profile.jfr");
        fs::write(&capture, b"recording").unwrap();
        let mock_jfr = dir.path().join("jfr");
        let cache_dir = dir.path().join("cache");
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_JFR", &mock_jfr);
        guard.set("INSIGHTS_JFR_CACHE_DIR", &cache_dir);

        let empty = || !cache_dir.exists() || fs::read_dir(&cache_dir).unwrap().next().is_none();
        write_executable_script(
            &mock_jfr,
            "#!/bin/sh\nprintf '{\"recording\":{\"events\":['\n",
        );
        let err = crate::open(&capture).unwrap_err();
        assert!(format!("{err:#}").contains("decode JFR JSON"));
        assert!(empty());
        write_executable_script(&mock_jfr, "#!/bin/sh\nprintf 'JFR failure' >&2\nexit 9\n");
        let err = crate::open(&capture).unwrap_err();
        assert!(format!("{err:#}").contains("JFR failure"));
        assert!(empty());

        let ready = dir.path().join("started");
        write_executable_script(
            &mock_jfr,
            &format!(
                "#!/bin/sh\nprintf '{{'\n: > \"{}\"\nsleep 30\n",
                ready.display()
            ),
        );
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let trigger = thread::spawn(move || {
            for _ in 0..200 {
                if ready.is_file() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            token.cancel();
            assert!(ready.is_file());
        });
        let err = crate::open_with_options(
            &capture,
            crate::OpenOptions {
                cancel: Some(cancel),
                ..Default::default()
            },
        )
        .unwrap_err();
        trigger.join().unwrap();
        assert!(crate::is_cancelled(&err), "{err:#}");
        assert!(empty());
    }

    #[cfg(unix)]
    #[test]
    fn utrace_converts_via_unreal_insights_rsp_and_caches_result() {
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("profile.utrace");
        fs::write(&capture, b"fake-utrace-stream").unwrap();

        let calls_log = dir.path().join("unreal_calls.log");
        let mock_unreal = dir.path().join("UnrealInsights");
        write_executable_script(
            &mock_unreal,
            &format!(
                "#!/bin/sh\n\
                 echo called >> \"{}\"\n\
                 rsp=\"\"\n\
                 for arg in \"$@\"; do\n\
                   case \"$arg\" in\n\
                     -ExecOnAnalysisCompleteCmd=@=*) rsp=\"${{arg#-ExecOnAnalysisCompleteCmd=@=}}\" ;;\n\
                   esac\n\
                 done\n\
                 out=$(cut -d'\"' -f2 \"$rsp\" | head -n 1)\n\
                 printf 'ThreadName,TimerName,StartTime,Duration\\nGameThread,Tick,0.001,0.004\\nRenderThread,ShadowDepths,0.002,0.006\\n' > \"$out\"\n",
                calls_log.display()
            ),
        );

        let cache_dir = dir.path().join("cache");
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_UNREAL", &mock_unreal);
        guard.set("INSIGHTS_UTRACE_CACHE_DIR", &cache_dir);

        let first = crate::open(&capture).unwrap().session;
        assert_eq!(first.source_format, SourceFormat::Unreal);
        assert_eq!(first.total_slice_count(), 2);

        let second = crate::open(&capture).unwrap().session;
        assert_eq!(second.total_slice_count(), 2);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn pix_gpu_capture_converts_via_pixtool_and_parses_events_and_counters() {
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("frame.wpix");
        // Non-SQLite header identifies a PIX GPU Capture rather than a Timing Capture.
        fs::write(&capture, b"PIXGPUCAPTURE0001").unwrap();

        let calls_log = dir.path().join("pixtool_calls.log");
        let mock_pixtool = dir.path().join("pixtool");
        write_executable_script(
            &mock_pixtool,
            &format!(
                "#!/bin/sh\n\
                 echo called >> \"{}\"\n\
                 out=\"\"\n\
                 while [ $# -gt 0 ]; do\n\
                   if [ \"$1\" = \"save-event-list\" ]; then out=\"$2\"; shift 2; continue; fi\n\
                   shift\n\
                 done\n\
                 printf 'Event ID,Name,Duration (ns),Queue,VS Invocations\\n10,ShadowPass,1200000,DirectQueue,4096\\n11,GBuffer,2500000,DirectQueue,16384\\n' > \"$out\"\n",
                calls_log.display()
            ),
        );

        let cache_dir = dir.path().join("cache");
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_PIXTOOL", &mock_pixtool);
        guard.set("INSIGHTS_PIX_CACHE_DIR", &cache_dir);

        let first = crate::open(&capture).unwrap().session;
        assert_eq!(first.source_format, SourceFormat::Pix);
        assert_eq!(first.device.backend.as_deref(), Some("D3D12"));
        assert_eq!(first.total_slice_count(), 2);
        assert_eq!(first.counters.len(), 1);
        assert_eq!(first.counters[0].name, "VS Invocations");

        let second = crate::open(&capture).unwrap().session;
        assert_eq!(second.total_slice_count(), 2);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);
    }

    #[test]
    fn missing_vendor_cli_falls_back_cleanly_to_viewer_only() {
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_NSYS", dir.path().join("missing-nsys"));
        guard.set("INSIGHTS_UNREAL", dir.path().join("missing-unreal"));
        guard.set("INSIGHTS_PIXTOOL", dir.path().join("missing-pixtool"));
        guard.set("INSIGHTS_PRESENTMON", dir.path().join("missing-presentmon"));
        guard.remove("PATH");

        let nsys = dir.path().join("a.nsys-rep");
        fs::write(&nsys, b"nsys").unwrap();
        let s1 = crate::open(&nsys).unwrap().session;
        assert_eq!(s1.source_format, SourceFormat::NsightSystems);
        assert!(s1.tracks.is_empty());

        let utrace = dir.path().join("a.utrace");
        fs::write(&utrace, b"utrace").unwrap();
        let s2 = crate::open(&utrace).unwrap().session;
        assert_eq!(s2.source_format, SourceFormat::Unreal);
        assert!(s2.tracks.is_empty());

        let pix = dir.path().join("a.wpix");
        fs::write(&pix, b"PIXGPU").unwrap();
        let s3 = crate::open(&pix).unwrap().session;
        assert_eq!(s3.source_format, SourceFormat::Pix);
        assert!(s3.tracks.is_empty());

        let etl = dir.path().join("a.etl");
        fs::write(&etl, b"ETWLOG").unwrap();
        let s4 = crate::open(&etl).unwrap().session;
        assert_eq!(s4.source_format, SourceFormat::PresentMon);
        assert!(s4.tracks.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn future_tracy_version_falls_back_to_tracy_csvexport_and_caches() {
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("future.tracy");

        // RFC 8878 single-segment raw-block Zstd frame encoding `b"tracy\x00\x63\x00"` (version 0.99.0)
        // so native TracyWorker deterministically returns `TracyError::VersionMismatch` without FFI.
        const ZSTD_FUTURE_HEADER: &[u8] = &[
            0x28, 0xb5, 0x2f, 0xfd, // Zstd magic
            0x20, // FHD: single segment, 1-byte FCS
            0x08, // FCS = 8 bytes
            0x41, 0x00, 0x00, // Last_Block=1, Raw_Block=0, Block_Size=8 ((8<<3)|1)
            b't', b'r', b'a', b'c', b'y', 0x00, 0x63, 0x00,
        ];
        let mut framed = Vec::new();
        framed.extend_from_slice(b"tZst");
        framed.extend_from_slice(&(ZSTD_FUTURE_HEADER.len() as u32).to_le_bytes());
        framed.extend_from_slice(ZSTD_FUTURE_HEADER);
        fs::write(&capture, &framed).unwrap();

        let calls_log = dir.path().join("csvexport_calls.log");
        let mock_export = dir.path().join("tracy-csvexport");
        write_executable_script(
            &mock_export,
            &format!(
                "#!/bin/sh\n\
                 echo \"$1\" >> \"{}\"\n\
                 if [ \"$1\" = \"-u\" ]; then\n\
                   printf 'name,src_file,src_line,ns_since_start,exec_time_ns,thread,value\\nFrame,main.cpp,10,1000,5000,1001,f=0\\nShadow,shadow.cpp,42,1500,2000,1001,cascades=4\\n'\n\
                 elif [ \"$1\" = \"-g\" ]; then\n\
                   printf 'name,src_file,Time from start of program,GPU execution time\\nShadowPass,gpu.cpp,2000,3500\\n'\n\
                 fi\n",
                calls_log.display()
            ),
        );

        let cache_dir = dir.path().join("cache");
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_TRACY_EXPORT", &mock_export);
        guard.set("INSIGHTS_TRACY_CACHE_DIR", &cache_dir);

        let first = crate::open(&capture).unwrap().session;
        assert_eq!(first.source_format, SourceFormat::Tracy);
        assert_eq!(first.tracks.len(), 2);
        assert_eq!(first.total_slice_count(), 3);
        assert!(first.tracks.iter().any(|t| t.domain() == TrackDomain::Cpu));
        assert!(first.tracks.iter().any(|t| t.domain() == TrackDomain::Gpu));
        assert!(first.warnings.iter().any(|w| w.contains("tracy-csvexport")));
        // Shared clock origin: CPU starts at 1000, GPU ends at 2000+3500=5500 -> end_ns = 5000 (1000..6000)
        assert_eq!(first.end_ns, 5000);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 2);

        // Second open must hit cache without re-running tracy-csvexport.
        let second = crate::open(&capture).unwrap().session;
        assert_eq!(second.total_slice_count(), 3);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 2);

        // `--no-cache` must bypass cache and re-run both `-u` and `-g`.
        let third = crate::open_with_options(
            &capture,
            crate::OpenOptions {
                no_cache: true,
                ..crate::OpenOptions::default()
            },
        )
        .unwrap()
        .session;
        assert_eq!(third.total_slice_count(), 3);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 4);

        // Without `tracy-csvexport`, version mismatch returns an actionable error.
        guard.set("INSIGHTS_TRACY_EXPORT", dir.path().join("missing-export"));
        guard.remove("PATH");
        let err = crate::open(&capture).expect_err("missing tracy-csvexport must report error");
        assert!(
            format!("{err:#}").contains("INSIGHTS_TRACY_EXPORT"),
            "unexpected error: {err:#}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ngfx_gputrace_decodes_via_isolated_ngfx_trace_and_falls_back_when_missing() {
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("scene.ngfx-gputrace");
        fs::write(&capture, b"WRPV\x0a\x00\x00\x00dummy-gputrace").unwrap();

        let calls_log = dir.path().join("ngfx_calls.log");
        let mock_ngfx = dir.path().join("ngfx-trace");
        write_executable_script(
            &mock_ngfx,
            &format!(
                "#!/bin/sh\n\
                 echo \"$1\" >> \"{}\"\n\
                 case \"$1\" in\n\
                   timeline)\n\
                     printf '{{\"lanes\":[{{\"device_index\":0,\"queue_index\":0,\"stream_index\":0,\"first_ns\":1000,\"last_ns\":9000,\"busy_ns\":7000,\"gap_ns\":1000,\"intervals\":[{{\"start_ns\":1000,\"end_ns\":5000,\"duration_ns\":4000,\"bucket_index\":0,\"first_call_index\":10,\"next_call_index\":25}},{{\"start_ns\":6000,\"end_ns\":9000,\"duration_ns\":3000,\"bucket_index\":1,\"first_call_index\":25,\"next_call_index\":40}}],\"gaps\":[]}}],\"frames\":[{{\"id\":\"f0\",\"kind\":\"presented\",\"index\":0,\"start_ns\":1000,\"end_ns\":9000,\"duration_ns\":8000}}]}}'\n\
                     ;;\n\
                   scopes)\n\
                     printf '{{\"items\":[{{\"kind\":\"debug_group\",\"id\":\"dg0\",\"label\":\"ShadowPass\",\"start_ns\":1000,\"end_ns\":5000,\"call_start\":10,\"call_stop\":25}}]}}'\n\
                     ;;\n\
                   quality)\n\
                     printf '{{\"gpu\":\"NVIDIA GeForce RTX 4090\",\"api\":\"Vulkan 1.3\"}}'\n\
                     ;;\n\
                 esac\n",
                calls_log.display()
            ),
        );

        let cache_dir = dir.path().join("cache");
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_NGFX_TRACE", &mock_ngfx);
        guard.set("INSIGHTS_NGFX_CACHE_DIR", &cache_dir);

        let first = crate::open(&capture).unwrap().session;
        assert_eq!(first.source_format, SourceFormat::NsightGraphics);
        assert_eq!(first.device.vendor.as_deref(), Some("NVIDIA"));
        assert_eq!(
            first.device.name.as_deref(),
            Some("NVIDIA GeForce RTX 4090")
        );
        assert_eq!(first.device.backend.as_deref(), Some("Vulkan 1.3"));
        assert_eq!(first.frames.len(), 1);
        assert_eq!(first.frames[0].duration_ns(), 8_000);
        assert_eq!(first.tracks.len(), 2);
        assert_eq!(first.total_slice_count(), 3);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 3);

        // Second open must hit cache without re-invoking ngfx-trace.
        let second = crate::open(&capture).unwrap().session;
        assert_eq!(second.total_slice_count(), 3);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 3);

        // `--no-cache` bypasses cache.
        let third = crate::open_with_options(
            &capture,
            crate::OpenOptions {
                no_cache: true,
                ..crate::OpenOptions::default()
            },
        )
        .unwrap()
        .session;
        assert_eq!(third.total_slice_count(), 3);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 6);

        // Missing `ngfx-trace` degrades cleanly to viewer_only.
        guard.set("INSIGHTS_NGFX_TRACE", dir.path().join("missing-ngfx-trace"));
        guard.remove("PATH");
        let fallback = crate::open(&capture).unwrap().session;
        assert_eq!(fallback.source_format, SourceFormat::NsightGraphics);
        assert!(fallback.tracks.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn presentmon_etl_converts_via_cli_caches_and_falls_back_when_missing() {
        let _lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("session.etl");
        fs::write(&capture, b"ETW-BINARY-CAPTURE").unwrap();

        let calls_log = dir.path().join("presentmon_calls.log");
        let mock_pm = dir.path().join("PresentMon");
        write_executable_script(
            &mock_pm,
            &format!(
                "#!/bin/sh\n\
                 echo called >> \"{}\"\n\
                 out=\"\"\n\
                 while [ $# -gt 0 ]; do\n\
                   if [ \"$1\" = \"--output_file\" ]; then out=\"$2\"; shift 2; continue; fi\n\
                   shift\n\
                 done\n\
                 printf 'Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,Dropped,TimeInSeconds,MsBetweenPresents,MsInPresentAPI,MsBetweenDisplayChange,MsUntilRenderComplete,MsUntilDisplayed\\ngame.exe,100,0x1,DXGI,0,0,0,0.016,16.0,0.5,16.0,12.0,15.5\\ngame.exe,100,0x1,DXGI,0,0,0,0.036,20.0,0.6,20.0,15.0,19.2\\n' > \"$out\"\n",
                calls_log.display()
            ),
        );

        let cache_dir = dir.path().join("etl_cache");
        let mut guard = EnvGuard::new();
        guard.set("INSIGHTS_PRESENTMON", &mock_pm);
        guard.set("INSIGHTS_ETL_CACHE_DIR", &cache_dir);

        let first = crate::open(&capture).unwrap().session;
        assert_eq!(first.source_format, SourceFormat::PresentMon);
        assert_eq!(first.frames.len(), 2);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);

        // Second open hits disk cache.
        let second = crate::open(&capture).unwrap().session;
        assert_eq!(second.frames.len(), 2);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);

        // A cached export still respects the selected stream.
        let filter = Columns {
            process: Some("999".into()),
            ..Default::default()
        };
        let err = crate::read_asset(&capture, ManifestAssetKind::PresentMon, &filter).unwrap_err();
        assert!(err.to_string().contains("no rows for selected process"));
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);

        // `--no-cache` forces a fresh PresentMon invocation.
        let third = crate::open_with_options(
            &capture,
            crate::OpenOptions {
                no_cache: true,
                ..crate::OpenOptions::default()
            },
        )
        .unwrap()
        .session;
        assert_eq!(third.frames.len(), 2);
        assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 2);

        // Missing PresentMon falls back cleanly to viewer_only.
        guard.set("INSIGHTS_PRESENTMON", dir.path().join("missing-presentmon"));
        guard.remove("PATH");
        let fallback = crate::open(&capture).unwrap().session;
        assert_eq!(fallback.source_format, SourceFormat::PresentMon);
        assert!(fallback.frames.is_empty());
    }

    #[test]
    fn duration_scale_from_header_respects_unit_boundaries() {
        assert_eq!(duration_scale_from_header("Duration (ns)"), 1.0);
        assert_eq!(duration_scale_from_header("duration_ns"), 1.0);
        assert_eq!(duration_scale_from_header("Duration (us)"), 1_000.0);
        assert_eq!(duration_scale_from_header("Duration (µs)"), 1_000.0);
        assert_eq!(duration_scale_from_header("duration_us"), 1_000.0);
        assert_eq!(duration_scale_from_header("Duration (ms)"), 1_000_000.0);
        assert_eq!(duration_scale_from_header("duration ms"), 1_000_000.0);
        assert_eq!(duration_scale_from_header("Duration (s)"), 1_000_000_000.0);
        // Plain English words ending in us/ms/ns/s must not be misclassified as units.
        assert_eq!(duration_scale_from_header("Status"), 1.0);
        assert_eq!(duration_scale_from_header("Minus"), 1.0);
        assert_eq!(duration_scale_from_header("Items"), 1.0);
        assert_eq!(duration_scale_from_header("Runs"), 1.0);
    }

    #[test]
    fn pix_event_list_csv_shifts_counter_timestamps_with_non_zero_start_time() {
        let dir = tempfile::tempdir().unwrap();
        let csv_path = dir.path().join("pix_events.csv");
        fs::write(
            &csv_path,
            "Event ID,Name,Start Time (ns),Duration (ns),Queue,VS Invocations\n\
             10,ShadowPass,5000000,1000000,DirectQueue,2048\n\
             11,GBuffer,6500000,2000000,DirectQueue,8192\n",
        )
        .unwrap();

        let session = parse_pix_event_list_csv(&csv_path).unwrap();
        assert_eq!(session.end_ns, 3_500_000);
        assert_eq!(session.counters.len(), 1);
        let samples = &session.counters[0].samples;
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].timestamp_ns, 0);
        assert_eq!(samples[1].timestamp_ns, 1_500_000);
        assert!(samples.iter().all(|s| s.timestamp_ns <= session.end_ns));
    }
}
