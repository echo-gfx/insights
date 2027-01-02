use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use csv::ReaderBuilder;
use insights_model::{AnnotationValue, RawAnnotation, SourceFormat, TraceSession, TrackDomain};
use insights_tools::cache::{self, FileFingerprint};
use insights_tools::{ToolKind, canonical_path, discover};

use crate::events::{Events, ZoneRecord};
use crate::tabular;

use super::{CONVERTER_SCHEMA_VERSION, ensure_non_empty_file, run_converter};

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
