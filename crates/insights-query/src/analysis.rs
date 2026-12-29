//! Headless frame pacing and evidence for excursions. All times are nanoseconds.
use super::{MarkerSummary, gpu_coverage, percentile, summarize_markers_in_range};
use insights_model::{
    CounterTrack, FlowKind, FrameRecord, SourceFormat, TraceSession, TrackDomain,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const DEFAULT_BUDGET_NS: u64 = 16_666_667;
pub const FPS_PRESETS: [u32; 5] = [30, 60, 90, 120, 144];

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct FrameStats {
    pub count: usize,
    pub mean_ns: f64,
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub p999_ns: u64,
    pub worst_ns: u64,
    pub one_percent_low_fps: f64,
    pub budget_ns: u64,
    pub over_budget: usize,
    /// Over budget or above the relative spike threshold. Absent in older histories.
    #[serde(default)]
    pub slow_frames: Option<usize>,
    /// Counts at <= 4, 8, 12, 16.67, 25, 33.33, 50, 100 ms, then slower.
    pub histogram: [usize; 9],
}
pub const BINS_NS: [u64; 8] = [
    4_000_000,
    8_000_000,
    12_000_000,
    16_666_667,
    25_000_000,
    33_333_333,
    50_000_000,
    100_000_000,
];
fn spike_threshold(median: u64) -> u64 {
    median.saturating_add((median / 2).max(1_000_000))
}

pub fn frame_stats(frames: &[FrameRecord], budget_ns: u64) -> Option<FrameStats> {
    if frames.is_empty() {
        return None;
    }
    let mut d: Vec<_> = frames.iter().map(|f| f.duration_ns()).collect();
    d.sort_unstable();
    frame_stats_from_sorted_durations(&d, budget_ns)
}

/// Computes frame statistics from durations sorted in ascending order.
///
/// This lets callers that also retain sorted durations avoid sorting the same
/// frame data twice.
pub fn frame_stats_from_sorted_durations(durations: &[u64], budget_ns: u64) -> Option<FrameStats> {
    if durations.is_empty() {
        return None;
    }
    debug_assert!(durations.windows(2).all(|pair| pair[0] <= pair[1]));
    let d = durations;
    let n = d.len();
    let mean = |v: &[u64]| v.iter().map(|x| *x as f64).sum::<f64>() / v.len() as f64;
    let mut histogram = [0; 9];
    for v in d {
        histogram[BINS_NS.partition_point(|x| x < v)] += 1;
    }
    let p50_ns = percentile(d, 50);
    let slow_limit = budget_ns.min(spike_threshold(p50_ns));
    Some(FrameStats {
        count: n,
        mean_ns: mean(d),
        p50_ns,
        p95_ns: percentile(d, 95),
        p99_ns: percentile(d, 99),
        p999_ns: d[(n * 999).div_ceil(1000) - 1],
        worst_ns: d[n - 1],
        one_percent_low_fps: 1e9 / mean(&d[n - n.div_ceil(100)..]).max(1.),
        budget_ns,
        over_budget: n - d.partition_point(|v| *v <= budget_ns),
        slow_frames: Some(n - d.partition_point(|v| *v <= slow_limit)),
        histogram,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CounterStats {
    pub name: String,
    pub unit: Option<String>,
    pub count: usize,
    pub mean: f64,
    pub peak: f64,
    pub min: f64,
}
pub fn counter_stats(s: &TraceSession, start: u64, end: u64) -> Vec<CounterStats> {
    s.counters
        .iter()
        .filter_map(|c| track_stats(c, start, end))
        .collect()
}

fn track_stats(c: &CounterTrack, start: u64, end: u64) -> Option<CounterStats> {
    let range = c.sample_range(start, end);
    let values = &c.values()[range];
    let mut count = 0usize;
    let mut sum = 0.0_f64;
    let mut min = f64::INFINITY;
    let mut peak = f64::NEG_INFINITY;
    for &v in values {
        if v.is_finite() {
            count += 1;
            sum += v;
            min = min.min(v);
            peak = peak.max(v);
        }
    }
    if count == 0 {
        return None;
    }
    Some(CounterStats {
        name: c.name.clone(),
        unit: c.unit.clone(),
        count,
        mean: sum / count as f64,
        peak,
        min,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct Contributor {
    pub domain: TrackDomain,
    pub path: Vec<String>,
    pub self_delta_ns: i64,
    pub inclusive_delta_ns: i64,
    pub calls_delta: i64,
}
#[derive(Debug, Clone, Serialize)]
pub struct CounterChange {
    pub name: String,
    pub delta: f64,
    pub unit: Option<String>,
}
#[derive(Debug, Clone, Serialize, Default)]
pub struct ResourceActivity {
    pub created: usize,
    pub destroyed: usize,
    pub allocated_bytes: u64,
    pub freed_bytes: u64,
}
pub(crate) fn resources(s: &TraceSession, lo: u64, hi: u64) -> ResourceActivity {
    let mut result = ResourceActivity::default();
    let i = s.resources.partition_point(|p| p.timestamp_ns < lo);
    for p in s.resources[i..].iter().take_while(|p| p.timestamp_ns < hi) {
        if p.created {
            result.created += 1;
            result.allocated_bytes = result.allocated_bytes.saturating_add(p.bytes);
        } else {
            result.destroyed += 1;
            result.freed_bytes = result.freed_bytes.saturating_add(p.bytes);
        }
    }
    result
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Evidence {
    pub reference_frame: Option<u64>,
    pub contributors: Vec<Contributor>,
    pub counters: Vec<CounterChange>,
    pub checks: Vec<String>,
    pub resources: ResourceActivity,
}
pub(crate) fn signed(head: u64, base: u64) -> i64 {
    (head as i128 - base as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// Compare non-overlapping slices clipped to the chosen frame, without
/// charging inclusive parent times again to the same cause.
pub fn explain_frame(s: &TraceSession, frame: &FrameRecord, reference: &FrameRecord) -> Evidence {
    let summary =
        |f: &FrameRecord| summarize_markers_in_range(s, Some((f.start_ns, f.end_ns)), None);
    let mut result = Evidence {
        reference_frame: Some(reference.frame_number),
        resources: resources(s, frame.start_ns, frame.end_ns),
        ..Evidence::default()
    };
    if result.resources.allocated_bytes
        > resources(s, reference.start_ns, reference.end_ns).allocated_bytes
    {
        result
            .checks
            .push("Inspect resource allocations and transfer pressure".into());
    }
    let base: HashMap<_, _> = summary(reference)
        .into_iter()
        .map(|m| {
            (
                (m.domain, m.path),
                (m.self_time_ns, m.inclusive_time_ns, m.stats.call_count),
            )
        })
        .collect();
    for m in summary(frame) {
        let (own, total, count) = base
            .get(&(m.domain, m.path.clone()))
            .copied()
            .unwrap_or_default();
        let self_delta_ns = signed(m.self_time_ns, own);
        let calls_delta = signed(m.stats.call_count, count);
        if (self_delta_ns <= 0 && calls_delta <= 0)
            || m.path
                .last()
                .is_some_and(|p| super::is_frame_container_name(p))
        {
            continue;
        }
        result.contributors.push(Contributor {
            domain: m.domain,
            path: m.path,
            self_delta_ns,
            inclusive_delta_ns: signed(m.inclusive_time_ns, total),
            calls_delta,
        });
    }
    result
        .contributors
        .sort_by_key(|m| std::cmp::Reverse((m.self_delta_ns, m.calls_delta)));
    result.contributors.truncate(8);
    for track in &s.counters {
        let stats = |f: &FrameRecord| track_stats(track, f.start_ns, f.end_ns);
        if let (Some(before), Some(after)) = (stats(reference), stats(frame))
            && after.mean != before.mean
        {
            result.counters.push(CounterChange {
                name: after.name,
                delta: after.mean - before.mean,
                unit: after.unit,
            });
        }
    }
    for (pattern, advice) in [
        (
            &[
                "compile",
                "pipelinecreation",
                "createpipeline",
                "creategraphicspipeline",
                "createcomputepipeline",
                "pso",
            ][..],
            "Check shader compilation and pipeline cache misses",
        ),
        (
            &["upload", "streaming", "load", "transfer"],
            "Check asset streaming and transfer size",
        ),
        (
            &["wait", "fence", "semaphore", "present", "acquire"],
            "Check synchronization, queue depth and present pacing",
        ),
    ] {
        if result.contributors.iter().any(|m| {
            m.path.last().is_some_and(|p| {
                let name = p.to_lowercase().replace([' ', '_'], "");
                pattern.iter().any(|k| name.contains(k))
            })
        }) {
            result.checks.push(advice.into());
        }
    }
    if result
        .counters
        .iter()
        .any(|c| c.delta < 0. && c.name.to_lowercase().contains("clock"))
    {
        result
            .checks
            .push("Check GPU clock, temperature and power limits".into());
    }
    result
}

#[derive(Serialize, Debug, Clone)]
pub struct Episode {
    pub kind: &'static str,
    pub phase: Option<String>,
    pub start_frame: u64,
    pub length: usize,
    pub worst_frame: u64,
    pub start_ns: u64,
    pub end_ns: u64,
    pub duration_ns: u64,
    pub evidence: Evidence,
}
#[derive(Serialize, Debug, Clone)]
pub struct PhaseStats {
    pub name: String,
    pub frames: FrameStats,
}
#[derive(Serialize, Debug, Clone, Default)]
pub struct Scheduling {
    pub coverage_percent: f64,
    pub overlap_ns: u64,
    pub covered_ns: u64,
    pub gap_ns: u64,
    pub track_gaps: usize,
    pub observed_span_ns: u64,
    pub submit_count: usize,
    pub submit_to_gpu_p50_ns: Option<u64>,
    pub submit_to_gpu_p95_ns: Option<u64>,
    pub waits_ns: BTreeMap<String, u64>,
    pub longest_linked_chain: Vec<String>,
    pub queue_overlap_ns: BTreeMap<String, u64>,
}
#[derive(Serialize, Debug, Clone)]
pub struct Analysis {
    pub frames: Option<FrameStats>,
    pub skipped_warmup: usize,
    pub phases: Vec<PhaseStats>,
    pub episodes: Vec<Episode>,
    pub episode_count: usize,
    pub counters: Vec<CounterStats>,
    pub resources: ResourceActivity,
    pub scheduling: Scheduling,
    pub warnings: Vec<String>,
}

/// Only follow explicit, sequential flow edges. Concurrent work is not summed.
fn linked_chain(s: &TraceSession, lo: u64, hi: u64) -> Vec<String> {
    type Node = (u32, u16, u32);
    let tracks: HashMap<_, _> = s.tracks.iter().map(|t| (t.id, t)).collect();
    let slice = |n: Node| tracks.get(&n.0)?.slice(n.1, n.2 as usize);
    let mut costs: HashMap<Node, (u64, Option<Node>)> = HashMap::new();
    let mut links: Vec<_> = s
        .flows
        .iter()
        .filter(|f| f.src_ts_ns >= lo && f.dst_ts_ns < hi && f.dst_ts_ns >= f.src_ts_ns)
        .filter_map(|e| {
            let a = (e.src_track_id, e.src_depth, e.src_slice_index);
            let b = (e.dst_track_id, e.dst_depth, e.dst_slice_index);
            let (src, dst) = (slice(a)?, slice(b)?);
            if src.end_ns() > dst.start_ns
                || src.start_ns >= dst.start_ns
                || dst.start_ns >= hi
                || src.end_ns() <= lo
            {
                return None;
            }
            Some((a, b, src, dst))
        })
        .collect();
    links.sort_by_key(|(_, _, src, dst)| (dst.start_ns, src.start_ns));
    for (a, b, src, dst) in links {
        let weight = costs
            .entry(a)
            .or_insert((src.end_ns() - src.start_ns.max(lo), None))
            .0
            + dst.end_ns().min(hi).saturating_sub(dst.start_ns);
        if costs.get(&b).is_none_or(|c| c.0 < weight) {
            costs.insert(b, (weight, Some(a)));
        }
    }
    let mut cursor = costs
        .iter()
        .filter(|(_, (_, p))| p.is_some())
        .max_by_key(|(k, (v, _))| (*v, **k))
        .map(|(n, _)| *n);
    let mut result = vec![];
    while let Some(n) = cursor {
        if let Some(name) = slice(n).and_then(|e| s.strings.get(e.name_id)) {
            result.push(name.to_string());
        }
        cursor = costs[&n].1;
    }
    result.reverse();
    result
}
pub(crate) fn scheduling(
    s: &TraceSession,
    lo: u64,
    hi: u64,
    markers: &[MarkerSummary],
    include_chain: bool,
) -> Scheduling {
    let gaps = gpu_coverage(s, Some((lo, hi)), 100_000, false);
    // A submission can spawn multiple GPU markers. Its queueing delay
    // stops at the first linked GPU event, not at every nested pass.
    let mut first_gpu = HashMap::new();
    for f in s
        .flows
        .iter()
        .filter(|f| f.kind == FlowKind::CpuToGpu && f.src_ts_ns >= lo && f.dst_ts_ns < hi)
    {
        if let Some(delay) = f.dst_ts_ns.checked_sub(f.src_ts_ns) {
            let key = (f.src_track_id, f.src_depth, f.src_slice_index, f.src_ts_ns);
            first_gpu
                .entry(key)
                .and_modify(|d: &mut u64| *d = (*d).min(delay))
                .or_insert(delay);
        }
    }
    let mut delays: Vec<_> = first_gpu.into_values().collect();
    delays.sort_unstable();
    let mut waits_ns = BTreeMap::new();
    for m in markers {
        let Some(leaf) = m.path.last() else { continue };
        let kind = if s.source_format == SourceFormat::Jfr {
            // Only named JDK events describe waits. A collection name or
            // sampled method containing "wait" is unrelated to this metric.
            match leaf.as_str() {
                "Thread park" => Some("park"),
                "Thread sleep" => Some("sleep"),
                "Monitor enter" => Some("monitor enter"),
                "Monitor wait" => Some("wait"),
                _ => None,
            }
        } else {
            let name = leaf.to_lowercase();
            ["semaphore", "fence", "present", "wait"]
                .into_iter()
                .find(|k| name.contains(*k))
        };
        if let Some(key) = kind {
            *waits_ns
                .entry(format!("{} {key}", m.domain.label()))
                .or_default() += m.self_time_ns;
        }
    }
    Scheduling {
        coverage_percent: gaps.coverage_percent,
        overlap_ns: gaps.overlap_ns,
        covered_ns: gaps.total_active_ns,
        gap_ns: gaps.total_bubble_ns,
        observed_span_ns: gaps.observed_span_ns,
        track_gaps: gaps.track_gap_count,
        submit_count: delays.len(),
        submit_to_gpu_p50_ns: (!delays.is_empty()).then(|| percentile(&delays, 50)),
        submit_to_gpu_p95_ns: (!delays.is_empty()).then(|| percentile(&delays, 95)),
        waits_ns,
        longest_linked_chain: if include_chain {
            linked_chain(s, lo, hi)
        } else {
            Vec::new()
        },
        queue_overlap_ns: gaps.queue_overlap_ns,
    }
}

pub fn analyze(s: &TraceSession, budget_ns: u64, warmup: usize, top: usize) -> Analysis {
    analyze_with_markers(s, budget_ns, warmup, top).0
}

pub(crate) fn analyze_with_markers(
    s: &TraceSession,
    budget_ns: u64,
    warmup: usize,
    top: usize,
) -> (Analysis, Vec<MarkerSummary>) {
    let skip = warmup.max(s.metadata.warmup_frames).min(s.frames.len());
    let frames = &s.frames[skip..];
    let stats = frame_stats(frames, budget_ns);
    let range = crate::comparison::measured_range(s, warmup);
    // Untimed replay can still supply action counters at timestamp zero.
    let (lo, hi) = range.unwrap_or((s.start_ns, u64::MAX));
    let mut warnings = s.warnings.clone();
    let mut episodes = Vec::new();
    let mut phases = Vec::new();
    let mut episode_count = 0;
    if let Some(summary) = frame_stats(&s.frames[..skip], budget_ns) {
        phases.push(PhaseStats {
            name: "Warm-up".into(),
            frames: summary,
        });
    }
    if let Some(stats) = &stats {
        if stats.count < 100 {
            warnings.push("Fewer than 100 frames. Tail percentiles can equal the maximum.".into());
        }
        let mut phase = s.metadata.phase.as_deref();
        let mut checkpoint = 0;
        let mut first = 0;
        let mut labels = Vec::with_capacity(frames.len());
        for (i, f) in frames.iter().enumerate() {
            while let Some(p) = s
                .checkpoints
                .get(checkpoint)
                .filter(|p| p.timestamp_ns <= f.start_ns)
            {
                if first < i
                    && let Some(label) = phase
                {
                    phases.push(PhaseStats {
                        name: label.into(),
                        frames: frame_stats(&frames[first..i], budget_ns).unwrap(),
                    });
                }
                phase = Some(&p.name);
                first = i;
                checkpoint += 1;
            }
            labels.push(phase);
        }
        if let Some(label) = phase
            && let Some(summary) = frame_stats(&frames[first..], budget_ns)
        {
            phases.push(PhaseStats {
                name: label.into(),
                frames: summary,
            });
        }
        let spike = spike_threshold(stats.p50_ns);
        let bad = |i: usize| frames[i].duration_ns() > budget_ns || frames[i].duration_ns() > spike;
        let mut runs = vec![];
        let mut i = 0;
        while i < frames.len() {
            if !bad(i) {
                i += 1;
                continue;
            }
            let start = i;
            let mut worst = i;
            while i < frames.len() && labels[i] == labels[start] && bad(i) {
                if frames[i].duration_ns() > frames[worst].duration_ns() {
                    worst = i;
                }
                i += 1;
            }
            runs.push((start, i, worst, false));
        }
        for i in 2..runs.len() {
            let a = runs[i - 1].0 - runs[i - 2].0;
            let b = runs[i].0 - runs[i - 1].0;
            if a.abs_diff(b) <= 1.max(a / 10)
                && labels[runs[i].0] == labels[runs[i - 1].0]
                && labels[runs[i].0] == labels[runs[i - 2].0]
            {
                for r in &mut runs[i - 2..=i] {
                    r.3 = true;
                }
            }
        }
        episode_count = runs.len();
        runs.sort_by_key(|r| std::cmp::Reverse(frames[r.2].duration_ns()));
        for (start, end, worst, periodic) in runs.into_iter().take(top) {
            let f = &frames[worst];
            let len = end - start;
            let kind = if len >= 5 {
                "sustained"
            } else if periodic {
                "periodic"
            } else if len > 1 {
                "burst"
            } else {
                "isolated"
            };
            let reference = (start.saturating_sub(60)..(end + 60).min(frames.len()))
                .filter(|&j| !bad(j) && labels[j] == labels[worst])
                .min_by_key(|&j| {
                    (
                        frames[j].duration_ns().abs_diff(stats.p50_ns),
                        j.abs_diff(worst),
                    )
                });
            let evidence = reference
                .map(|j| explain_frame(s, f, &frames[j]))
                .unwrap_or_else(|| Evidence {
                    resources: resources(s, f.start_ns, f.end_ns),
                    ..Default::default()
                });
            episodes.push(Episode {
                kind,
                phase: labels[worst].map(String::from),
                start_frame: frames[start].frame_number,
                length: len,
                worst_frame: f.frame_number,
                start_ns: f.start_ns,
                end_ns: f.end_ns,
                duration_ns: f.duration_ns(),
                evidence,
            });
        }
    } else {
        warnings.push("No complete frames after warm-up. Frame metrics unavailable.".into());
    }
    let markers = summarize_markers_in_range(s, range, None);
    let analysis = Analysis {
        frames: stats,
        skipped_warmup: skip,
        phases,
        episodes,
        episode_count,
        counters: counter_stats(s, lo, hi),
        resources: resources(s, lo, hi),
        scheduling: scheduling(s, lo, hi, &markers, true),
        warnings,
    };
    (analysis, markers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_frame_durations_match_the_regular_frame_statistics() {
        let frames = [10, 20, 30, 40].map(|duration_ns| FrameRecord {
            frame_number: 0,
            start_ns: 0,
            end_ns: duration_ns,
        });
        let mut durations = frames.map(|frame| frame.duration_ns());
        durations.sort_unstable();

        let regular = frame_stats(&frames, 25).unwrap();
        let sorted = frame_stats_from_sorted_durations(&durations, 25).unwrap();
        assert_eq!(sorted.count, regular.count);
        assert_eq!(sorted.mean_ns, regular.mean_ns);
        assert_eq!(sorted.p50_ns, regular.p50_ns);
        assert_eq!(sorted.p95_ns, regular.p95_ns);
        assert_eq!(sorted.p99_ns, regular.p99_ns);
        assert_eq!(sorted.worst_ns, regular.worst_ns);
        assert_eq!(sorted.over_budget, regular.over_budget);
        assert!(frame_stats_from_sorted_durations(&[], 25).is_none());
    }

    #[test]
    fn jfr_waits_use_jdk_event_kinds_and_exclude_samples_and_gc_names() {
        let s = insights_ingest::jfr::parse_json(br#"{"recording":{"events":[
            {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:00Z","duration":"PT0.003S"}},
            {"type":"jdk.ThreadSleep","values":{"startTime":"2026-01-01T00:00:01Z","duration":"PT0.005S"}},
            {"type":"jdk.JavaMonitorEnter","values":{"startTime":"2026-01-01T00:00:02Z","duration":"PT0.007S"}},
            {"type":"jdk.JavaMonitorWait","values":{"startTime":"2026-01-01T00:00:03Z","duration":"PT0.011S"}},
            {"type":"jdk.GCPhasePause","values":{"startTime":"2026-01-01T00:00:04Z","duration":"PT0.02S","name":"Wait for workers"}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:05Z","stackTrace":{"frames":[{"method":{"name":"wait"}}]}}}
        ]}}"#.as_slice()).unwrap();
        let waits = analyze(&s, DEFAULT_BUDGET_NS, 0, 1).scheduling.waits_ns;
        assert_eq!(waits.len(), 4);
        assert_eq!(waits["CPU park"], 3_000_000);
        assert_eq!(waits["CPU sleep"], 5_000_000);
        assert_eq!(waits["CPU monitor enter"], 7_000_000);
        assert_eq!(waits["CPU wait"], 11_000_000);
    }

    #[test]
    fn frame_evidence_compares_the_same_counter_and_unit() {
        let session = insights_ingest::chrome::parse(
            br#"[
            {"ph":"C","name":"Clock","ts":0,"args":{"value":1.5,"unit":"GHz"}},
            {"ph":"C","name":"Clock","ts":0,"args":{"value":1500,"unit":"MHz"}},
            {"ph":"C","name":"Clock","ts":1,"args":{"value":1.5,"unit":"GHz"}},
            {"ph":"C","name":"Clock","ts":1,"args":{"value":1500,"unit":"MHz"}}
        ]"#
            .as_slice(),
        )
        .unwrap();
        assert_eq!(session.counters.len(), 2);
        let frame = |n| FrameRecord {
            frame_number: n,
            start_ns: n * 1000,
            end_ns: (n + 1) * 1000,
        };
        assert!(
            explain_frame(&session, &frame(1), &frame(0))
                .counters
                .is_empty()
        );
    }

    #[test]
    fn fanout_counts_one_delay_for_a_submission() {
        let s = insights_ingest::chrome::parse(
            br#"[
          {"ph":"X","name":"Submit","ts":1,"dur":1,"tid":1,"args":{"submit_id":1}},
          {"ph":"X","name":"Draw","ts":3,"dur":1,"tid":2,"cat":"gpu","args":{"submit_id":1}},
          {"ph":"X","name":"Draw","ts":5,"dur":1,"tid":2,"cat":"gpu","args":{"submit_id":1}}
        ]"#
            .as_slice(),
        )
        .unwrap();
        assert_eq!(s.flows.len(), 2);
        let q = analyze(&s, DEFAULT_BUDGET_NS, 0, 1).scheduling;
        assert_eq!(q.submit_count, 1);
        assert_eq!(q.submit_to_gpu_p95_ns, Some(1000));
    }
    #[test]
    fn warmup_preserves_unframed_work_in_analysis_and_comparison() {
        let session = insights_ingest::chrome::parse(
            br#"[{"ph":"X","name":"Draw","cat":"gpu","ts":10,"dur":1200}]"#.as_slice(),
        )
        .unwrap();
        let analysis = analyze(&session, DEFAULT_BUDGET_NS, 3, 1);
        assert_eq!(analysis.skipped_warmup, 0);
        assert_eq!(analysis.scheduling.covered_ns, 1_200_000);
        let comparison = crate::comparison::compare(&session, &session, 3, DEFAULT_BUDGET_NS, None);
        assert_eq!(comparison.markers.len(), 1);
        assert_eq!(comparison.markers[0].path, ["Draw"]);
    }

    #[test]
    fn separates_periodic_and_sustained_and_warmup() {
        let mut s = TraceSession::empty();
        for i in 0..30 {
            let dt = if matches!(i, 0 | 3 | 8 | 13 | 20..=26) {
                30_000_000
            } else {
                10_000_000
            };
            s.frames.push(FrameRecord {
                frame_number: i,
                start_ns: s.end_ns,
                end_ns: s.end_ns + dt,
            });
            s.end_ns += dt;
        }
        let a = analyze(&s, DEFAULT_BUDGET_NS, 1, 10);
        assert_eq!(a.episode_count, 4);
        assert_eq!(a.episodes[0].kind, "periodic");
        assert_eq!(a.episodes[3].kind, "sustained");
        assert!(a.episodes[0].evidence.reference_frame.is_some());
        let stats = a.frames.unwrap();
        assert_eq!(stats.count, 29);
        assert_eq!(stats.over_budget, 10);
        assert_eq!(stats.histogram.iter().sum::<usize>(), 29);
        assert_eq!(stats.p999_ns, 30_000_000);

        // Three regularly spaced excursions in phases A, B, A are unrelated.
        for (index, name) in [(1, "A"), (6, "B"), (11, "A")] {
            s.checkpoints.push(insights_model::Checkpoint {
                timestamp_ns: s.frames[index].start_ns,
                name: name.into(),
            });
        }
        let a = analyze(&s, DEFAULT_BUDGET_NS, 1, 10);
        assert!(a.episodes.iter().all(|e| e.kind != "periodic"));
    }
}
