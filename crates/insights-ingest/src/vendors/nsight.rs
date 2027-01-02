use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use anyhow::{Result, ensure};
use insights_model::{SourceFormat, TraceSession, TrackDomain};
use insights_tools::cache::{self, FileFingerprint};
use insights_tools::{ToolKind, canonical_path, discover};

use crate::events::{Events, ZoneRecord};
use crate::manifest::ManifestAssetKind;

use super::{
    CONVERTER_SCHEMA_VERSION, cache_key_for, ensure_non_empty_file, run_cached_json_cmd,
    run_converter_to,
};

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
            OsStr::new("timeline"),
            capture_os,
            OsStr::new("--min-gap-ns"),
            OsStr::new("0"),
        ],
        timeline_cache.as_deref(),
        use_cache,
        "ngfx-trace timeline",
    )?;
    let scopes = run_cached_json_cmd(
        &tool.executable,
        &[
            OsStr::new("scopes"),
            capture_os,
            OsStr::new("debug-group"),
            OsStr::new("--limit"),
            OsStr::new("10000"),
        ],
        scopes_cache.as_deref(),
        use_cache,
        "ngfx-trace scopes",
    )
    .ok();
    let quality = run_cached_json_cmd(
        &tool.executable,
        &[OsStr::new("quality"), capture_os],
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
