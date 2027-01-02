//! Evidence in one local half-open interval. Source clocks and identity are
//! resolved by the caller. No duration is summed across threads or recordings.

use crate::{comparison::Instance, is_frame_container_name};
use insights_model::{SampleKind, SourceFormat, StringId, TraceSession};
use rustc_hash::FxHashMap;
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlap {
    pub instance: Instance,
    /// Only the part inside the window, even for a much longer enclosing span.
    pub duration_ns: u64,
}

/// Frequency of the most common sampled leaf across threads, within one
/// sampling stream. The first occurrence is a concrete stack to inspect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SamplePeak {
    pub first: Instance,
    pub count: usize,
    pub total: usize,
}

#[derive(Default)]
struct Samples {
    by_leaf: FxHashMap<StringId, (usize, Instance)>,
    total: usize,
}

impl Samples {
    fn record(&mut self, name: StringId, hit: Instance) {
        self.total += 1;
        let (count, first) = self.by_leaf.entry(name).or_insert((0, hit));
        *count += 1;
        *first = hit.min(*first);
    }

    fn peak(self) -> Option<SamplePeak> {
        let (count, first) = self
            .by_leaf
            .into_values()
            .max_by_key(|&(count, hit)| (count, Reverse(hit)))?;
        Some(SamplePeak {
            first,
            count,
            total: self.total,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowEvidence {
    pub spans: usize,
    pub counter_samples: usize,
    pub longest: Option<Overlap>,
    pub gc_pause: Option<Overlap>,
    pub wait: Option<Overlap>,
    pub io: Option<Overlap>,
    pub cpu: Option<SamplePeak>,
    pub allocation: Option<SamplePeak>,
}

impl WindowEvidence {
    pub fn samples(&self) -> usize {
        self.cpu.map_or(0, |v| v.total) + self.allocation.map_or(0, |v| v.total)
    }
}

/// Events whose membership in a selection depends on the clock offset.
/// Each candidate is counted once. A single offset need not move them all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoundaryCounts {
    pub inside: usize,
    pub outside: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSensitivity {
    pub error_ns: u64,
    pub spans: BoundaryCounts,
    pub samples: BoundaryCounts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryEvent {
    MayLeave,
    MayEnter,
}

/// Check a specific event against the same half-open window as the counts.
/// Zero-duration events occupy one timestamp for membership only.
pub fn boundary_event(
    (lo, hi): (i128, i128),
    start: i128,
    duration_ns: u64,
    error_ns: u64,
) -> Option<BoundaryEvent> {
    if lo >= hi || error_ns == 0 {
        return None;
    }
    let end = start.saturating_add(duration_ns.max(1).into());
    let error = i128::from(error_ns);
    if start < hi && end > lo {
        (start >= hi.saturating_sub(error) || end <= lo.saturating_add(error))
            .then_some(BoundaryEvent::MayLeave)
    } else {
        (start < hi.saturating_add(error) && end > lo.saturating_sub(error))
            .then_some(BoundaryEvent::MayEnter)
    }
}

/// Use the original, unclipped window in the recording's local coordinates.
/// Clipping before shifting would invent an uncertain edge at the data limit.
/// Counter readings and changes in overlap duration alone are not counted.
pub fn clock_sensitivity(
    session: &TraceSession,
    (lo, hi): (i128, i128),
    error_ns: u64,
) -> Option<ClockSensitivity> {
    if error_ns == 0 || lo >= hi || session.start_ns >= session.end_ns {
        return None;
    }
    let error = i128::from(error_ns);
    let clip = |t: i128| t.clamp(session.start_ns.into(), session.end_ns.into()) as u64;
    let earliest = (
        clip(lo.saturating_sub(error)),
        clip(hi.saturating_sub(error)),
    );
    let latest = (
        clip(lo.saturating_add(error)),
        clip(hi.saturating_add(error)),
    );
    if earliest.0 >= latest.1 {
        return None;
    }
    let (lo, hi) = (clip(lo), clip(hi));
    let mut spans = BoundaryCounts::default();
    let mut samples = BoundaryCounts::default();
    for track in &session.tracks {
        if let Some((_, lane)) = track.as_samples() {
            let possible = lane.interval_range(earliest.0, latest.1);
            if possible.is_empty() {
                continue;
            }
            let nominal = lane.interval_range(lo, hi).len();
            let early = lane.interval_range(earliest.0, earliest.1);
            let late = lane.interval_range(latest.0, latest.1);
            let certain = early
                .end
                .min(late.end)
                .saturating_sub(early.start.max(late.start));
            samples.inside += nominal - certain;
            samples.outside += possible.len() - nominal;
            continue;
        }
        for lane in track.lanes() {
            // The union includes events visible at an intermediate offset
            // only. An event present at both extremes overlaps every shift,
            // even when the two extreme windows are disjoint.
            let possible = lane.interval_range(earliest.0, latest.1);
            if possible.is_empty() {
                continue;
            }
            let nominal = lane.interval_range(lo, hi).len();
            let early = lane.interval_range(earliest.0, earliest.1);
            let late = lane.interval_range(latest.0, latest.1);
            let certain = early
                .end
                .min(late.end)
                .saturating_sub(early.start.max(late.start));
            spans.inside += nominal - certain;
            spans.outside += possible.len() - nominal;
        }
    }
    (spans != BoundaryCounts::default() || samples != BoundaryCounts::default()).then_some(
        ClockSensitivity {
            error_ns,
            spans,
            samples,
        },
    )
}

/// Count observations and find useful jump targets without building the
/// marker trie or scanning slices outside the window. The longest event is
/// descriptive only. In particular, a wait on another thread may be benign.
pub fn inspect_window(session: &TraceSession, (lo, hi): (u64, u64)) -> WindowEvidence {
    let mut result = WindowEvidence::default();
    if lo >= hi {
        return result;
    }
    let mut cpu = Samples::default();
    let mut allocation = Samples::default();
    for track in &session.tracks {
        if let Some((kind, lane)) = track.as_samples() {
            let stream = match kind {
                SampleKind::Cpu => &mut cpu,
                SampleKind::Allocation => &mut allocation,
            };
            let range = lane.interval_range(lo, hi);
            for index in range {
                let leaf_name_id = session
                    .stacks
                    .frame_name(lane.stack_id(index))
                    .unwrap_or(track.name_id);
                let hit = Instance {
                    track_id: track.id,
                    depth: 0,
                    slice_index: index,
                    start_ns: lane.timestamp_ns(index),
                };
                stream.record(leaf_name_id, hit);
            }
            continue;
        }
        for (depth, lane) in track.lanes().iter().enumerate() {
            let Ok(depth) = u16::try_from(depth) else {
                break;
            };
            let range = lane.interval_range(lo, hi);
            result.spans += range.len();
            for index in range {
                let start_ns = lane.start_ns(index);
                let end_ns = lane.end_ns(index);
                let name_id = lane.name_id(index);
                let category_id = lane.category_id(index);
                let duration_ns = end_ns.min(hi).saturating_sub(lo.max(start_ns));
                let overlap = Overlap {
                    instance: Instance {
                        track_id: track.id,
                        depth,
                        slice_index: index,
                        start_ns,
                    },
                    duration_ns,
                };
                if result.longest.is_none_or(|v| duration_ns > v.duration_ns)
                    && !is_frame_container_name(session.strings.get(name_id).unwrap_or_default())
                {
                    result.longest = Some(overlap);
                }
                if session.source_format == SourceFormat::Jfr {
                    let target = match session.strings.get(category_id) {
                        Some("jfr.gc.pause") => &mut result.gc_pause,
                        Some("jfr.thread.wait" | "jfr.thread.lock") => &mut result.wait,
                        Some("jfr.io") => &mut result.io,
                        _ => continue,
                    };
                    if target.is_none_or(|v| duration_ns > v.duration_ns) {
                        *target = Some(overlap);
                    }
                }
            }
        }
    }
    result.cpu = cpu.peak();
    result.allocation = allocation.peak();
    for counter in &session.counters {
        result.counter_samples += counter.sample_range(lo, hi).len();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_boundaries_agree_with_every_integer_shift_of_a_short_window() {
        let session = insights_ingest::jfr::parse_json(br#"{"recording":{"events":[
            {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:00Z","duration":"PT0.000000010S"}},
            {"type":"jdk.FileRead","values":{"startTime":"2026-01-01T00:00:00.000000004Z","duration":"PT0.000000002S"}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00Z"}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00.000000005Z"}},
            {"type":"jdk.ObjectAllocationSample","values":{"startTime":"2026-01-01T00:00:00.000000010Z"}},
            {"type":"jdk.CPULoad","values":{"startTime":"2026-01-01T00:00:00.000000011Z","jvmUser":0.75}}
        ]}}"#.as_slice()).unwrap();
        // Exercise blank margins, disjoint extremes, nested spans, and an
        // event visible only at an intermediate shift. Counters are excluded.
        for lo in -6..=13_i128 {
            for hi in lo..=17 {
                for error in 0..=5_i128 {
                    let expected = |events: &[(i128, i128)]| {
                        let mut counts = BoundaryCounts::default();
                        for &(start, end) in events {
                            let overlaps = |shift: i128| {
                                lo < hi && start < hi + shift && end.max(start + 1) > lo + shift
                            };
                            let change = if overlaps(0) && !(-error..=error).all(overlaps) {
                                counts.inside += 1;
                                Some(BoundaryEvent::MayLeave)
                            } else if !overlaps(0) && (-error..=error).any(overlaps) {
                                counts.outside += 1;
                                Some(BoundaryEvent::MayEnter)
                            } else {
                                None
                            };
                            assert_eq!(
                                change,
                                boundary_event((lo, hi), start, (end - start) as u64, error as u64)
                            );
                        }
                        counts
                    };
                    let actual = clock_sensitivity(&session, (lo, hi), error as u64);
                    let spans = expected(&[(0, 10), (4, 6)]);
                    let samples = expected(&[(0, 0), (5, 5), (10, 10)]);
                    assert_eq!(
                        actual,
                        (spans != BoundaryCounts::default()
                            || samples != BoundaryCounts::default())
                        .then_some(ClockSensitivity {
                            error_ns: error as u64,
                            spans,
                            samples
                        }),
                        "[{lo}, {hi}) ±{error}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_single_counter_point_is_inside_the_recording() {
        let session = insights_ingest::chrome::parse(
            br#"[{"ph":"C","name":"Load","ts":50,"args":{"value":42}}]"#.as_slice(),
        )
        .unwrap();
        assert_eq!(session.end_ns, 1);
        let range = (session.start_ns, session.end_ns);
        assert_eq!(inspect_window(&session, range).counter_samples, 1);
        assert_eq!(
            crate::query_counter_lod(&session.counters[0], range.0, range.1, 10).visible_max,
            42.0
        );
    }

    #[test]
    fn samples_on_half_open_edges_are_visible_without_any_elapsed_time() {
        let session = insights_ingest::jfr::parse_json(
            br#"{"recording":{"events":[
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00Z"}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00.001Z"}}
        ]}}"#
                .as_slice(),
        )
        .unwrap();
        let track = &session.tracks[0];
        assert_eq!(session.end_ns, 1_000_001);
        assert!(track.is_sample());
        for (lo, hi) in [(0, 1_000_000), (1_000_000, 1_000_001)] {
            let window = inspect_window(&session, (lo, hi));
            assert_eq!(window.samples(), 1);
            assert_eq!(window.cpu.unwrap().first.start_ns, lo);
            assert_eq!(window.spans, 0);
            assert!(matches!(crate::query_lod(track, lo, hi, 1024).as_slice(),
                [crate::DrawPrimitive::Aggregate {count: 1, active_duration_ns: 0, start_ns, ..}] if *start_ns == lo));
        }
        assert!(
            crate::comparison::representative(
                &session,
                track.domain(),
                &["Execution sample".into()],
                None,
                None
            )
            .is_none()
        );
    }

    #[test]
    fn jfr_points_and_intervals_are_distinct_and_clipped_at_frame_edges() {
        let data = br#"{"recording":{"events":[
            {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:00Z","duration":"PT0.1S"}},
            {"type":"jdk.GCPhasePause","values":{"startTime":"2026-01-01T00:00:00.015Z","duration":"PT0.010S"}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00.010Z"}},
            {"type":"jdk.CPULoad","values":{"startTime":"2026-01-01T00:00:00.016Z","jvmUser":0.6}},
            {"type":"jdk.ObjectAllocationSample","values":{"startTime":"2026-01-01T00:00:00.020Z"}}
        ]}}"#;
        let session = insights_ingest::jfr::parse_json(data.as_slice()).unwrap();
        let result = inspect_window(&session, (10_000_000, 20_000_000));
        assert_eq!(result.spans, 2);
        assert_eq!(result.samples(), 1);
        assert_eq!(result.counter_samples, 1);
        assert_eq!(result.cpu.unwrap().first.start_ns, 10_000_000);
        assert!(result.allocation.is_none());
        assert_eq!(result.longest.unwrap().duration_ns, 10_000_000);
        assert_eq!(result.wait, result.longest);
        assert_eq!(result.gc_pause.unwrap().duration_ns, 5_000_000);
        assert_eq!(crate::summarize_markers(&session).len(), 2);
        assert_eq!(inspect_window(&session, (0, 0)), WindowEvidence::default());
    }

    #[test]
    fn jfr_wait_and_io_targets_use_overlap_instead_of_full_duration() {
        let data = br#"{"recording":{"events":[
            {"type":"jdk.ThreadSleep","values":{"startTime":"2026-01-01T00:00:00Z","duration":"PT0.011S"}},
            {"type":"jdk.JavaMonitorEnter","values":{"startTime":"2026-01-01T00:00:00.012Z","duration":"PT0.007S"}},
            {"type":"jdk.FileRead","values":{"startTime":"2026-01-01T00:00:00.014Z","duration":"PT0.004S"}},
            {"type":"jdk.SocketWrite","values":{"startTime":"2026-01-01T00:00:00.018Z","duration":"PT1S"}}
        ]}}"#;
        let session = insights_ingest::jfr::parse_json(data.as_slice()).unwrap();
        let result = inspect_window(&session, (10_000_000, 20_000_000));
        assert_eq!(result.spans, 4);
        assert_eq!(result.wait.unwrap().instance.start_ns, 12_000_000);
        assert_eq!(result.wait.unwrap().duration_ns, 7_000_000);
        assert_eq!(result.io.unwrap().instance.start_ns, 14_000_000);
        assert_eq!(result.io.unwrap().duration_ns, 4_000_000);
    }

    #[test]
    fn jfr_leaf_counts_keep_streams_separate_and_break_ties_by_time() {
        let data = br#"{"recording":{"events":[
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00Z","sampledThread":{"javaName":"Z"}}},
            {"type":"jdk.NativeMethodSample","values":{"startTime":"2026-01-01T00:00:00.001Z"}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00.002Z","sampledThread":{"javaName":"A"}}},
            {"type":"jdk.ObjectAllocationSample","values":{"startTime":"2026-01-01T00:00:00.003Z","weight":10000}},
            {"type":"jdk.NativeMethodSample","values":{"startTime":"2026-01-01T00:00:00.004Z"}}
        ]}}"#;
        let session = insights_ingest::jfr::parse_json(data.as_slice()).unwrap();
        let result = inspect_window(&session, (0, session.end_ns));
        assert_eq!(result.samples(), 5);
        let cpu = result.cpu.unwrap();
        assert_eq!((cpu.count, cpu.total, cpu.first.start_ns), (2, 4, 0));
        let alloc = result.allocation.unwrap();
        assert_eq!(
            (alloc.count, alloc.total, alloc.first.start_ns),
            (1, 1, 3_000_000)
        );
        let cpu = inspect_window(&session, (1, session.end_ns)).cpu.unwrap();
        assert_eq!(
            (cpu.count, cpu.total, cpu.first.start_ns),
            (2, 3, 1_000_000)
        );
        assert!(crate::summarize_markers(&session).is_empty());
    }
}
