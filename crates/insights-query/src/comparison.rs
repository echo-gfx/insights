//! Domain-aware marker comparisons and exact instance lookup, independent of the GUI.
use crate::{
    MarkerDiff, MarkerStatistics,
    analysis::{FrameStats, frame_stats},
    diff_summaries, summarize_markers_in_range,
};
use insights_model::{TraceSession, Track, TrackDomain, TrackId};
use serde::Serialize;

/// Select the same population for the table, representative events and reports.
pub fn measured_range(s: &TraceSession, warmup: usize) -> Option<(u64, u64)> {
    let skip = warmup.max(s.metadata.warmup_frames).min(s.frames.len());
    (skip > 0).then(|| {
        (
            s.frames.get(skip).map_or(s.end_ns, |f| f.start_ns),
            s.end_ns,
        )
    })
}

/// Explain differences without assigning a pass/fail verdict or treating PID as stable.
pub fn context_warnings(base: &TraceSession, head: &TraceSession) -> Vec<String> {
    let (a, b) = (&base.metadata, &head.metadata);
    let mut notes = Vec::new();
    if a.ambiguous_stream || b.ambiguous_stream {
        notes.push("Multiple streams in preview. Select a process and swapchain or track prefix before attributing a change.".into());
    }
    if let (Some(x), Some(y)) = (&a.application, &b.application)
        && !x.eq_ignore_ascii_case(y)
    {
        notes.push(format!(
            "Different applications ({x} / {y}). Verify the selected streams."
        ));
    }
    if a.track_prefix != b.track_prefix {
        notes.push("Different track filters. Verify the selected applications.".into());
    }
    if base.source_format != head.source_format || a.frame_source != b.frame_source {
        notes.push("Timing sources differ. Check how each tool defines a frame.".into());
    }
    if a.capture_mode != b.capture_mode
        || [a, b]
            .iter()
            .any(|m| matches!(m.capture_mode.as_deref(), Some("sampled" | "replay")))
    {
        notes.push(
            "Check collection modes. Sampled or replayed timings can differ from live timings."
                .into(),
        );
    }
    if let (Some(x), Some(y)) = (a.seed, b.seed)
        && x != y
    {
        notes.push(format!("Different scenario seeds ({x} / {y})."));
    }
    for (name, x, y) in [
        ("scenario", &a.scenario, &b.scenario),
        ("phase", &a.phase, &b.phase),
        ("marker namespace", &a.marker_namespace, &b.marker_namespace),
        ("graphics API", &a.backend, &b.backend),
        ("GPU", &a.gpu, &b.gpu),
        ("driver", &a.driver, &b.driver),
        ("resolution", &a.resolution, &b.resolution),
        ("quality", &a.quality, &b.quality),
    ] {
        if let (Some(x), Some(y)) = (x, y)
            && x != y
        {
            notes.push(format!("Different {name} ({x} / {y})."));
        }
    }
    notes
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub base_frames: Option<FrameStats>,
    pub head_frames: Option<FrameStats>,
    pub markers: Vec<MarkerDiff>,
    pub warnings: Vec<String>,
}

pub fn compare(
    base: &TraceSession,
    head: &TraceSession,
    warmup: usize,
    budget_ns: u64,
    domain: Option<TrackDomain>,
) -> Comparison {
    let frames = |s: &TraceSession| {
        frame_stats(
            s.frames
                .get(warmup.max(s.metadata.warmup_frames)..)
                .unwrap_or_default(),
            budget_ns,
        )
    };
    let markers =
        |s: &TraceSession| summarize_markers_in_range(s, measured_range(s, warmup), domain);
    let mut warnings = context_warnings(base, head);
    for (label, s) in [("Base", base), ("Head", head)] {
        warnings.extend(s.warnings.iter().map(|w| format!("{label} · {w}")));
        if measured_range(s, warmup).is_some_and(|(lo, hi)| lo >= hi) {
            warnings.push(format!("{label} · No complete frames after warm-up."));
        }
    }
    Comparison {
        base_frames: frames(base),
        head_frames: frames(head),
        markers: diff_summaries(&markers(base), &markers(head)),
        warnings,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Metric {
    #[default]
    Mean,
    P50,
    P95,
    P99,
}

impl Metric {
    pub fn value(self, stats: MarkerStatistics) -> f64 {
        match self {
            Self::Mean => stats.mean_ns,
            Self::P50 => stats.p50_ns as f64,
            Self::P95 => stats.p95_ns as f64,
            Self::P99 => stats.p99_ns as f64,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Regression,
    Improvement,
    Stable,
    Added,
    Removed,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    pub delta_ns: Option<f64>,
    pub percent: Option<f64>,
    pub status: Status,
}

impl MarkerDiff {
    pub fn change(&self, metric: Metric, threshold_pct: f64) -> Change {
        let base = self.base.map(|s| metric.value(s));
        let head = self.head.map(|s| metric.value(s));
        let delta_ns = base.zip(head).map(|(a, b)| b - a);
        let percent = delta_ns
            .zip(base)
            .filter(|(_, a)| *a > 0.0)
            .map(|(d, a)| d / a * 100.);
        let status = match (base, head, percent) {
            (None, Some(_), _) => Status::Added,
            (Some(_), None, _) => Status::Removed,
            (_, _, None) => Status::Unavailable,
            (_, _, Some(p)) if p > threshold_pct => Status::Regression,
            (_, _, Some(p)) if p < -threshold_pct => Status::Improvement,
            _ => Status::Stable,
        };
        Change {
            delta_ns,
            percent,
            status,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instance {
    pub start_ns: u64,
    pub track_id: TrackId,
    pub depth: u16,
    pub slice_index: usize,
}

/// Match all immediate ancestors, including the absence of an extra enclosing parent.
/// This mirrors the parent relation used by summarize_markers_in_range.
pub fn matches_path(
    session: &TraceSession,
    track: &Track,
    depth: u16,
    index: usize,
    path: &[String],
) -> bool {
    let Some(mut slice) = track.slice(depth, index) else {
        return false;
    };
    let mut segments = path.iter().rev();
    for d in (0..=depth as usize).rev() {
        if !segments
            .next()
            .is_some_and(|name| session.strings.get(slice.name_id) == Some(name.as_str()))
        {
            return false;
        }
        if d == 0 {
            break;
        }
        let Some(parent_idx) = track.lanes[d - 1].find_parent_of(slice) else {
            break;
        };
        slice = &track.lanes[d - 1].slices[parent_idx];
    }
    segments.next().is_none()
}

/// None chooses the longest matching occurrence. A target selects the closest
/// duration from the same (optionally clipped) population as the statistic.
pub fn representative(
    session: &TraceSession,
    domain: TrackDomain,
    path: &[String],
    target_ns: Option<f64>,
    scope: Option<(u64, u64)>,
) -> Option<Instance> {
    let leaf = path.last()?.as_str();
    if let Some((lo, hi)) = scope
        && lo >= hi
    {
        return None;
    }
    let mut best: Option<(f64, Instance)> = None;
    for track in session.tracks.iter().filter(|t| t.domain() == domain) {
        for (d, lane) in track.lanes.iter().enumerate().skip(path.len() - 1) {
            let Ok(depth) = u16::try_from(d) else { break };
            let range = match scope {
                Some((lo, hi)) => lane.interval_range(lo, hi),
                None => 0..lane.slices.len(),
            };
            for index in range {
                let slice = lane.slices[index];
                if session.strings.get(slice.name_id) != Some(leaf) {
                    continue;
                }
                let duration = match scope {
                    Some((lo, hi)) => slice
                        .end_ns()
                        .min(hi)
                        .saturating_sub(slice.start_ns.max(lo))
                        as f64,
                    None => slice.dur_ns as f64,
                };
                let score = target_ns.map_or(-duration, |target| (duration - target).abs());
                let candidate = Instance {
                    start_ns: slice.start_ns,
                    track_id: track.id,
                    depth,
                    slice_index: index,
                };
                if best.is_none_or(|prev| (score, candidate) < prev)
                    && matches_path(session, track, depth, index, path)
                {
                    best = Some((score, candidate));
                }
            }
        }
    }
    best.map(|(_, hit)| hit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_diff;
    use insights_ingest::synthetic::{SyntheticConfig, generate};

    fn stats(mean: u64, p95: u64) -> MarkerStatistics {
        MarkerStatistics {
            mean_ns: mean as f64,
            p95_ns: p95,
            min_ns: 0,
            max_ns: p95,
            p50_ns: mean,
            p99_ns: p95,
            call_count: 100,
        }
    }

    #[test]
    fn comparisons_note_known_environment_changes_without_hiding_frames() {
        let mut a = generate(&SyntheticConfig {
            slice_count: 1000,
            frame_count: 8,
            ..Default::default()
        })
        .unwrap();
        let mut b = a.clone();
        a.metadata.seed = Some(42);
        a.metadata.driver = Some("1".into());
        b.metadata.seed = Some(43);
        b.metadata.driver = Some("2".into());
        b.metadata.warmup_frames = 3;
        let result = compare(&a, &b, 1, 16_666_667, None);
        assert!(result.warnings.iter().any(|w| w.contains("driver")));
        assert!(result.warnings.iter().any(|w| w.contains("seeds")));
        assert_eq!(result.base_frames.unwrap().count, 7);
        assert_eq!(result.head_frames.unwrap().count, 5);
        assert!(!result.markers.is_empty());
    }

    #[test]
    fn status_uses_selected_metric_and_preserves_missing_values() {
        let compare = |a, b| build_diff(TrackDomain::Gpu, vec![], a, b);
        let before = Some(stats(100, 200));
        let after = Some(stats(101, 170));
        let row = compare(before, after);
        assert_eq!(row.change(Metric::Mean, 1.).status, Status::Stable);
        assert_eq!(row.change(Metric::P95, 1.).status, Status::Improvement);
        assert_eq!(row.change(Metric::Mean, 0.).status, Status::Regression);
        assert_eq!(
            compare(None, after).change(Metric::Mean, 1.).status,
            Status::Added
        );
        assert_eq!(
            compare(before, None).change(Metric::Mean, 1.).status,
            Status::Removed
        );
        assert_eq!(
            compare(Some(stats(0, 0)), after).change(Metric::Mean, 1.),
            Change {
                delta_ns: Some(101.),
                percent: None,
                status: Status::Unavailable
            }
        );
    }

    #[test]
    fn instance_matches_scope_domain_and_full_ancestry() {
        let s = generate(&SyntheticConfig {
            slice_count: 1000,
            frame_count: 8,
            ..Default::default()
        })
        .unwrap();
        let path = ["Frame".to_owned(), "ShadowPass".to_owned()];
        let frame = s.frames[4];
        for domain in [TrackDomain::Cpu, TrackDomain::Gpu] {
            let scope = Some((frame.start_ns, frame.end_ns));
            let hit = representative(&s, domain, &path, Some(2e6), scope).unwrap();
            assert!(hit.start_ns >= frame.start_ns && hit.start_ns < frame.end_ns);
            assert_eq!(
                s.tracks
                    .iter()
                    .find(|t| t.id == hit.track_id)
                    .unwrap()
                    .domain(),
                domain
            );
            assert!(representative(&s, domain, &path[1..], None, None).is_none());
            assert!(
                representative(
                    &s,
                    domain,
                    &["Other".into(), "ShadowPass".into()],
                    None,
                    None
                )
                .is_none()
            );
        }
    }
}
