use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use csv::ReaderBuilder;
use insights_model::{SourceFormat, TraceSession, TrackDomain};
use insights_tools::cache;
use insights_tools::{ToolKind, canonical_path, discover};

use crate::events::{Events, ZoneRecord};
use crate::tabular;

use super::{cache_key_for, ensure_non_empty_file, run_converter_to};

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

pub(crate) fn duration_scale_from_header(raw: &str) -> f64 {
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
