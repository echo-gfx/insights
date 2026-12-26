use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use insights_model::{StringId, StringInterner, TraceSession, Track, TrackDomain, TrackId};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GpuBubble {
    pub track_id: TrackId,
    pub track_name: String,
    pub depth: u16,
    pub start_ns: u64,
    pub end_ns: u64,
    pub duration_ns: u64,
    pub prev_slice_name: String,
    pub next_slice_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct GpuBubbleReport {
    pub bubbles: Vec<GpuBubble>,
    pub track_gap_count: usize,
    pub queue_overlap_ns: BTreeMap<String, u64>,
    pub total_active_ns: u64,
    pub total_bubble_ns: u64,
    /// Union of visible intervals divided by the span between first and last observed work.
    pub coverage_percent: f64,
    pub overlap_ns: u64,
    pub observed_span_ns: u64,
}

impl GpuBubbleReport {
    pub fn largest_bubbles(&self, limit: usize) -> Vec<&GpuBubble> {
        let mut sorted: Vec<&GpuBubble> = self.bubbles.iter().collect();
        sorted.sort_unstable_by(|a, b| {
            b.duration_ns
                .cmp(&a.duration_ns)
                .then_with(|| a.start_ns.cmp(&b.start_ns))
        });
        sorted.truncate(limit);
        sorted
    }
}

#[inline]
pub(crate) fn is_frame_container_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 5
        && bytes[..5].eq_ignore_ascii_case(b"frame")
        && (bytes.len() == 5 || bytes[5] == b' ' || bytes[5] == b'#')
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle_lower: &[u8]) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.len();
    if h.len() < n {
        return false;
    }
    for i in 0..=h.len() - n {
        if h[i..i + n]
            .iter()
            .zip(needle_lower)
            .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        {
            return true;
        }
    }
    false
}

fn queue_class(track_name: &str) -> Option<usize> {
    if contains_ascii_ci(track_name, b"graphics") || contains_ascii_ci(track_name, b"universal") {
        Some(0)
    } else if contains_ascii_ci(track_name, b"compute") {
        Some(1)
    } else if contains_ascii_ci(track_name, b"copy")
        || contains_ascii_ci(track_name, b"transfer")
        || contains_ascii_ci(track_name, b"dma")
    {
        Some(2)
    } else {
        None
    }
}

/// Returns the lane depth holding GPU render passes for bubble detection and visualization.
///
/// Explicit frame wrappers describe the measurement window. Use their
/// children, or omit a wrapper-only track from observed GPU work.
pub(crate) fn gpu_pass_lane_depth(track: &Track, strings: &StringInterner) -> Option<u16> {
    if track.domain() != TrackDomain::Gpu || track.lanes.is_empty() {
        return None;
    }
    let root_slices = &track.lanes[0].slices;
    if !root_slices.is_empty()
        && root_slices
            .iter()
            .all(|slice| is_frame_container_name(strings.get(slice.name_id).unwrap_or("")))
    {
        track
            .lanes
            .get(1)
            .filter(|l| !l.slices.is_empty())
            .map(|_| 1)
    } else {
        Some(0)
    }
}

/// Detects idle gaps (`>= min_gap_ns`) between consecutive GPU render passes across GPU tracks.
pub fn detect_gpu_bubbles(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
    min_gap_ns: u64,
) -> GpuBubbleReport {
    gpu_coverage(session, time_range, min_gap_ns, true)
}

const QUEUE_PAIRS: [(usize, usize, &str); 3] = [
    (0, 1, "graphics_compute"),
    (0, 2, "graphics_copy"),
    (1, 2, "compute_copy"),
];

// Summary-only queries need the union, overlap and number of gaps without
// allocating a list of labels for every gap in a large recording.
pub(crate) fn gpu_coverage(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
    min_gap_ns: u64,
    include_details: bool,
) -> GpuBubbleReport {
    if let Some((t_start, t_end)) = time_range
        && t_start >= t_end
    {
        return GpuBubbleReport::default();
    }

    let mut bubbles = Vec::new();
    let mut track_gap_count = 0;
    let mut classes = Vec::new();
    // Each lane is sorted. Merge their endpoints with a bounded heap rather
    // than copying/sorting millions of start/end events.
    let mut lanes = Vec::new();

    for track in &session.tracks {
        let Some(depth) = gpu_pass_lane_depth(track, &session.strings) else {
            continue;
        };
        let Some(lane) = track.lanes.get(depth as usize) else {
            continue;
        };
        let range = match time_range {
            Some((t0, t1)) => lane.interval_range(t0, t1),
            None => 0..lane.slices.len(),
        };
        if range.is_empty() {
            continue;
        }
        let track_name = session.strings.get(track.name_id).unwrap_or("GPU Queue");
        classes.push(queue_class(track_name));

        let mut prev_end: Option<u64> = None;
        let mut prev_name_id: Option<StringId> = None;
        lanes.push(&lane.slices[range.clone()]);

        if !include_details {
            continue;
        }
        for slice in &lane.slices[range] {
            let (s_start, s_end) = match time_range {
                Some((t0, t1)) => (slice.start_ns.max(t0), slice.end_ns().min(t1)),
                None => (slice.start_ns, slice.end_ns()),
            };
            if s_end <= s_start {
                continue;
            }

            if let (Some(p_end), Some(p_name_id)) = (prev_end, prev_name_id) {
                if s_start > p_end {
                    let gap = s_start - p_end;
                    if gap >= min_gap_ns {
                        bubbles.push(GpuBubble {
                            track_id: track.id,
                            track_name: track_name.to_owned(),
                            depth,
                            start_ns: p_end,
                            end_ns: s_start,
                            duration_ns: gap,
                            prev_slice_name: session
                                .strings
                                .get(p_name_id)
                                .unwrap_or("Unknown")
                                .to_owned(),
                            next_slice_name: session
                                .strings
                                .get(slice.name_id)
                                .unwrap_or("Unknown")
                                .to_owned(),
                        });
                    }
                }
                if s_end >= p_end {
                    prev_end = Some(s_end);
                    prev_name_id = Some(slice.name_id);
                }
            } else {
                prev_end = Some(s_end);
                prev_name_id = Some(slice.name_id);
            }
        }
    }

    bubbles.sort_unstable_by_key(|b| (b.start_ns, b.track_id));
    // A queue gap is only a gap in observed work if no other queue covers it.
    let mut endpoints = BinaryHeap::with_capacity(lanes.len());
    let (lo, hi) = time_range.unwrap_or((0, u64::MAX));
    let next_nonzero = |slices: &[insights_model::Slice], mut idx: usize| {
        while let Some(slice) = slices.get(idx) {
            let s = slice.start_ns.max(lo);
            let e = slice.end_ns().min(hi);
            if e > s {
                return Some((idx, s, e));
            }
            idx += 1;
        }
        None
    };
    for (idx, lane) in lanes.iter().enumerate() {
        if let Some((slice_idx, s, _)) = next_nonzero(lane, 0) {
            endpoints.push(Reverse((s, idx, slice_idx, false)));
        }
    }
    let first = endpoints.peek().map_or(0, |e| e.0.0);
    let mut last = first;
    let (mut active, mut total_active_ns, mut total_bubble_ns, mut overlap_ns) = (0usize, 0, 0, 0);
    let mut active_class = [0usize; 3];
    let mut observed = [false; 3];
    let mut pair_overlap = [0u64; 3];
    while let Some(Reverse((ts, lane, i, end))) = endpoints.pop() {
        let dt = ts.saturating_sub(last);
        if dt > 0 && active >= 2 {
            for (j, (a, b, _)) in QUEUE_PAIRS.iter().copied().enumerate() {
                if active_class[a] > 0 && active_class[b] > 0 {
                    pair_overlap[j] += dt;
                }
            }
        }
        if let Some(class) = classes[lane] {
            if end {
                active_class[class] -= 1;
                observed[class] |= ts > lanes[lane][i].start_ns.max(lo);
            } else {
                active_class[class] += 1;
            }
        }
        if active > 0 {
            total_active_ns += dt;
        } else if dt >= min_gap_ns {
            total_bubble_ns += dt;
        }
        if active >= 2 {
            overlap_ns += dt;
        }
        last = ts;
        if end {
            active -= 1;
            if let Some((next_idx, next_start, _)) = next_nonzero(lanes[lane], i + 1) {
                if next_start > ts && next_start - ts >= min_gap_ns {
                    track_gap_count += 1;
                }
                endpoints.push(Reverse((next_start, lane, next_idx, false)));
            }
        } else {
            active += 1;
            endpoints.push(Reverse((
                lanes[lane][i].end_ns().min(hi).max(ts),
                lane,
                i,
                true,
            )));
        }
    }
    let observed_span_ns = last.saturating_sub(first);
    let queue_overlap_ns = QUEUE_PAIRS
        .into_iter()
        .zip(pair_overlap)
        .filter(|((a, b, _), _)| observed[*a] && observed[*b])
        .map(|((_, _, name), ns)| (name.to_owned(), ns))
        .collect();
    GpuBubbleReport {
        bubbles,
        track_gap_count,
        queue_overlap_ns,
        total_active_ns,
        total_bubble_ns,
        overlap_ns,
        observed_span_ns,
        coverage_percent: total_active_ns as f64 / observed_span_ns.max(1) as f64 * 100.0,
    }
}
