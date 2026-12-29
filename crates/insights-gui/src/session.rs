//! Trace session loading, frame stats, and display formatting shared by views and panels.

use insights_i18n::{t, tr};
use std::path::Path;
use std::sync::Arc;

use insights_ingest::manifest::LinkedAsset;
#[cfg(test)]
use insights_ingest::synthetic::{SyntheticConfig, generate};
use insights_model::TraceSession;
use insights_query::analysis::{DEFAULT_BUDGET_NS, frame_stats_from_sorted_durations};

use crate::theme::TimeUnit;

/// Loaded trace session paired with any manifest-linked assets (such as `.rdc` captures).
#[derive(Clone, Debug)]
pub(crate) struct LoadedSession {
    pub session: Arc<TraceSession>,
    pub primary: Option<LinkedAsset>,
    pub manifest: Option<std::path::PathBuf>,
    pub linked_assets: Arc<Vec<LinkedAsset>>,
}

impl LoadedSession {
    pub(crate) fn from_session(session: TraceSession) -> Self {
        Self {
            session: Arc::new(session),
            primary: None,
            manifest: None,
            linked_assets: Arc::new(Vec::new()),
        }
    }
}

/// One of the slowest frames captured in a session, for quick jump navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlowFrameEntry {
    pub frame_number: u64,
    pub start_ns: u64,
    pub end_ns: u64,
    pub duration_ns: u64,
}

/// Precomputed frame-time summary statistics derived once per loaded session.
#[derive(Clone, Debug, Default)]
pub(crate) struct FrameSummaryStats {
    pub frame_count: usize,
    pub avg_ns: f64,
    pub avg_fps: f64,
    pub min_ns: u64,
    pub max_ns: u64,
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub slowest_frames: Vec<SlowFrameEntry>,
    durations_sorted: Vec<u64>,
}

impl FrameSummaryStats {
    pub(crate) fn from_session(session: &TraceSession) -> Self {
        let frames = session
            .frames
            .get(session.metadata.warmup_frames..)
            .unwrap_or_default();
        if frames.is_empty() {
            return Self::default();
        }
        let mut durations: Vec<u64> = frames.iter().map(|frame| frame.duration_ns()).collect();
        durations.sort_unstable();
        // Budget-dependent FrameStats fields are ignored; budgets are applied on demand
        // through over_budget_count.
        let stats = frame_stats_from_sorted_durations(&durations, DEFAULT_BUDGET_NS)
            .expect("non-empty frames have frame statistics");
        let avg_fps = if stats.mean_ns > 0.0 {
            1_000_000_000.0 / stats.mean_ns
        } else {
            0.0
        };
        let mut slowest_frames: Vec<SlowFrameEntry> = frames
            .iter()
            .map(|frame| SlowFrameEntry {
                frame_number: frame.frame_number,
                start_ns: frame.start_ns,
                end_ns: frame.end_ns,
                duration_ns: frame.duration_ns(),
            })
            .collect();
        let compare_slowest = |a: &SlowFrameEntry, b: &SlowFrameEntry| {
            b.duration_ns
                .cmp(&a.duration_ns)
                .then_with(|| a.frame_number.cmp(&b.frame_number))
        };
        if slowest_frames.len() > 5 {
            slowest_frames.select_nth_unstable_by(5, compare_slowest);
        }
        slowest_frames.truncate(5);
        slowest_frames.sort_unstable_by(compare_slowest);
        Self {
            frame_count: stats.count,
            avg_ns: stats.mean_ns,
            avg_fps,
            min_ns: durations[0],
            max_ns: stats.worst_ns,
            p50_ns: stats.p50_ns,
            p95_ns: stats.p95_ns,
            p99_ns: stats.p99_ns,
            slowest_frames,
            durations_sorted: durations,
        }
    }

    pub(crate) fn over_budget_count(&self, budget_ns: u64) -> usize {
        let idx = self.durations_sorted.partition_point(|&d| d <= budget_ns);
        self.durations_sorted.len().saturating_sub(idx)
    }
}

pub(crate) fn load_session_with_options(
    source: Option<&Path>,
    asset: Option<LinkedAsset>,
    options: insights_ingest::OpenOptions,
) -> anyhow::Result<LoadedSession> {
    if let Some(mut asset) = asset {
        let session = insights_ingest::read_asset_with_options(
            &asset.path,
            asset.kind,
            &asset.columns,
            options,
        )?;
        // The binding describes the parent recording's selection.
        asset.binding = None;
        let mut loaded = LoadedSession::from_session(session);
        loaded.primary = Some(asset);
        return Ok(loaded);
    }
    match source {
        None => Ok(LoadedSession::from_session(TraceSession::empty())),
        Some(path) => {
            let bundle = insights_ingest::open_with_options(path, options)?;
            Ok(LoadedSession {
                session: Arc::new(bundle.session),
                primary: Some(bundle.primary),
                manifest: bundle.manifest_path,
                linked_assets: Arc::new(bundle.linked_assets),
            })
        }
    }
}

#[cfg(test)]
pub(crate) fn load_synthetic_demo(slices: usize, frames: usize) -> anyhow::Result<LoadedSession> {
    let session = generate(&SyntheticConfig {
        slice_count: slices,
        frame_count: frames,
        ..SyntheticConfig::default()
    })?;
    Ok(LoadedSession::from_session(session))
}

pub(crate) fn format_source(source: insights_model::SourceFormat) -> &'static str {
    match source {
        insights_model::SourceFormat::Synthetic => t!("ui.session.synthetic_trace"),
        insights_model::SourceFormat::Perfetto => t!("ui.session.perfetto_trace"),
        insights_model::SourceFormat::Tracy => t!("ui.session.tracy_trace"),
        insights_model::SourceFormat::RadeonGpuProfiler => t!("ui.session.rgp_trace"),
        insights_model::SourceFormat::RenderDoc => t!("ui.session.renderdoc_capture"),
        insights_model::SourceFormat::Manifest => t!("ui.session.insights_manifest"),
        insights_model::SourceFormat::ChromeTrace => "Chrome Trace",
        insights_model::SourceFormat::PresentMon => "PresentMon",
        insights_model::SourceFormat::MangoHud => "MangoHud",
        insights_model::SourceFormat::FrameLog => t!("ui.session.frame_log"),
        insights_model::SourceFormat::TracyCsv => "Tracy CSV",
        insights_model::SourceFormat::Unreal => "Unreal",
        insights_model::SourceFormat::Jfr => "JFR",
        insights_model::SourceFormat::NsightGraphics => "Nsight Graphics",
        insights_model::SourceFormat::Pix => "PIX",
        insights_model::SourceFormat::NsightSystems => "Nsight Systems",
    }
}

/// Formats a nanosecond duration according to the user's preferred [`TimeUnit`].
pub(crate) fn format_duration(value_ns: f64, unit: TimeUnit) -> String {
    match unit {
        TimeUnit::Ms => format!("{:.3} ms", value_ns / 1_000_000.0),
        TimeUnit::Us => format!("{:.1} µs", value_ns / 1_000.0),
        TimeUnit::Auto => {
            let abs = value_ns.abs();
            if abs >= 1_000_000_000.0 {
                format!("{:.2} s", value_ns / 1_000_000_000.0)
            } else if abs >= 10_000_000.0 {
                format!("{:.2} ms", value_ns / 1_000_000.0)
            } else if abs >= 1_000_000.0 {
                format!("{:.3} ms", value_ns / 1_000_000.0)
            } else if abs >= 1_000.0 {
                format!("{:.1} µs", value_ns / 1_000.0)
            } else {
                format!("{value_ns:.0} ns")
            }
        }
    }
}

/// Formats a point timestamp compactly for tooltips and cursor readouts.
pub(crate) fn format_tick(relative_ns: u64, unit: TimeUnit) -> String {
    match unit {
        TimeUnit::Ms => format_scaled_value(relative_ns, 1_000_000, "ms", 2),
        TimeUnit::Us => format_scaled_value(relative_ns, 1_000, "µs", 1),
        TimeUnit::Auto => {
            if relative_ns == 0 {
                "0".to_owned()
            } else if relative_ns >= 1_000_000_000 {
                format!("{:.2} s", relative_ns as f64 / 1_000_000_000.0)
            } else if relative_ns >= 1_000_000 {
                format!("{:.2} ms", relative_ns as f64 / 1_000_000.0)
            } else if relative_ns >= 1_000 {
                format!("{:.1} µs", relative_ns as f64 / 1_000.0)
            } else {
                format!("{relative_ns} ns")
            }
        }
    }
}

/// Formats a ruler tick using a uniform unit derived from `step_ns`, trimming
/// trailing `.00` on clean integer multiples so `0 ms` aligns with `250 ms`.
pub(crate) fn format_ruler_tick(relative_ns: u64, step_ns: u64, unit: TimeUnit) -> String {
    let step = step_ns.max(1);
    let (scale, suffix) = match unit {
        TimeUnit::Ms => (1_000_000_u64, "ms"),
        TimeUnit::Us => (1_000_u64, "µs"),
        TimeUnit::Auto => {
            if step >= 1_000_000_000 {
                (1_000_000_000_u64, "s")
            } else if step >= 1_000_000 {
                (1_000_000_u64, "ms")
            } else if step >= 1_000 {
                (1_000_u64, "µs")
            } else {
                (1_u64, "ns")
            }
        }
    };
    let decimals = if scale == 1 || step.is_multiple_of(scale) {
        0
    } else if scale >= 10 && step.is_multiple_of(scale / 10) {
        1
    } else {
        2
    };
    format_scaled_value(relative_ns, scale, suffix, decimals)
}

fn format_scaled_value(relative_ns: u64, scale: u64, suffix: &str, decimals: usize) -> String {
    if relative_ns == 0 {
        return format!("0 {suffix}");
    }
    let val = relative_ns as f64 / scale as f64;
    match decimals {
        0 => format!("{val:.0} {suffix}"),
        1 => format!("{val:.1} {suffix}"),
        _ => format!("{val:.2} {suffix}"),
    }
}

pub(crate) fn format_file_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats an integer count with thousands separators (e.g. `99,840`).
pub(crate) fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let bytes = digits.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

pub(crate) fn status_label(status: insights_query::comparison::Status) -> &'static str {
    use insights_query::comparison::Status::*;
    tr(match status {
        Regression => "Regression",
        Improvement => "Improvement",
        Stable => "Stable",
        Added => "Added",
        Removed => "Removed",
        Unavailable => "Unavailable",
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{CallStackTable, DeviceInfo, FrameRecord, SourceFormat, StringPool};

    #[test]
    fn format_duration_respects_time_unit() {
        assert_eq!(format_duration(500.0, TimeUnit::Auto), "500 ns");
        assert_eq!(format_duration(42_500.0, TimeUnit::Auto), "42.5 µs");
        assert_eq!(format_duration(1_234_000.0, TimeUnit::Auto), "1.234 ms");
        assert_eq!(format_duration(16_666_667.0, TimeUnit::Auto), "16.67 ms");
        assert_eq!(format_duration(42_500.0, TimeUnit::Ms), "0.043 ms");
        assert_eq!(format_duration(1_234_000.0, TimeUnit::Us), "1234.0 µs");
    }

    #[test]
    fn file_sizes_preserve_small_cache_entries() {
        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(373), "373 B");
        assert_eq!(format_file_size(1536), "1.5 KiB");
        assert_eq!(format_file_size(3 << 20), "3.0 MiB");
        assert_eq!(format_file_size(5 << 30), "5.00 GiB");
    }

    #[test]
    fn format_count_adds_commas() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1,000");
        assert_eq!(format_count(99_840), "99,840");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }

    #[test]
    fn frame_summary_stats_computes_percentiles_and_over_budget() {
        let frames: Vec<FrameRecord> = (1..=10)
            .map(|i| FrameRecord {
                frame_number: i,
                start_ns: 0,
                end_ns: i * 5_000_000,
            })
            .collect();
        let session = TraceSession {
            source_format: SourceFormat::Synthetic,
            metadata: Default::default(),
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: DeviceInfo::default(),
            start_ns: 0,
            end_ns: 50_000_000,
            frames,
            tracks: Vec::new(),
            counters: Vec::new(),
            flows: Vec::new(),
            strings: StringPool::default(),
            stacks: CallStackTable::default(),
        };
        let stats = FrameSummaryStats::from_session(&session);
        assert_eq!(stats.frame_count, 10);
        assert_eq!(stats.min_ns, 5_000_000);
        assert_eq!(stats.max_ns, 50_000_000);
        assert_eq!(stats.over_budget_count(16_666_667), 7);
        assert_eq!(stats.over_budget_count(50_000_000), 0);
        assert_eq!(stats.slowest_frames.len(), 5);
        assert_eq!(stats.slowest_frames[0].frame_number, 10);
        assert_eq!(stats.slowest_frames[4].frame_number, 6);
    }

    #[test]
    fn format_ruler_tick_uses_uniform_unit_and_trims_clean_zeros() {
        assert_eq!(format_ruler_tick(0, 250_000_000, TimeUnit::Auto), "0 ms");
        assert_eq!(
            format_ruler_tick(500_000_000, 250_000_000, TimeUnit::Auto),
            "500 ms"
        );
        assert_eq!(
            format_ruler_tick(1_500_000, 500_000, TimeUnit::Auto),
            "1500 µs"
        );
        assert_eq!(
            format_ruler_tick(1_500_000, 1_500_000, TimeUnit::Auto),
            "1.5 ms"
        );
        assert_eq!(format_ruler_tick(0, 1_000_000_000, TimeUnit::Auto), "0 s");
        assert_eq!(
            format_ruler_tick(2_000_000_000, 1_000_000_000, TimeUnit::Auto),
            "2 s"
        );
        assert_eq!(format_ruler_tick(0, 50_000, TimeUnit::Auto), "0 µs");
        assert_eq!(format_ruler_tick(150_000, 50_000, TimeUnit::Auto), "150 µs");
        assert_eq!(format_ruler_tick(0, 50_000, TimeUnit::Ms), "0 ms");
    }
}
