use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use insights_model::{StringId, TraceSession, TrackDomain, TrackId};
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
    // Each depth is sorted and non-overlapping. Merge the next endpoint
    // from each lane, counting a queue once even when several depths are busy.
    let (lo, hi) = time_range.unwrap_or((0, u64::MAX));
    let next_work = |lane: &insights_model::DepthLane, from: usize, end: usize| {
        (from..end).find(|&i| {
            lane.end_ns(i).min(hi) > lane.start_ns(i).max(lo)
                && !is_frame_container_name(
                    session.strings.get(lane.name_id(i)).unwrap_or_default(),
                )
                && session.strings.get(lane.category_id(i)) != Some("insights.frame")
        })
    };
    struct Queue<'a> {
        id: TrackId,
        name: &'a str,
        class: Option<usize>,
        busy_lanes: usize,
        previous: Option<(u64, StringId)>,
    }
    let mut endpoints = BinaryHeap::new();
    let mut lanes = Vec::new();
    let mut queues = Vec::new();
    for track in session
        .tracks
        .iter()
        .filter(|t| t.domain() == TrackDomain::Gpu)
    {
        let name = session.strings.get(track.name_id).unwrap_or("GPU Queue");
        let queue = queues.len();
        queues.push(Queue {
            id: track.id,
            name,
            class: queue_class(name),
            busy_lanes: 0,
            previous: None,
        });
        for (depth, lane) in track.lanes().iter().enumerate() {
            let range = match time_range {
                Some((t0, t1)) => lane.interval_range(t0, t1),
                None => 0..lane.len(),
            };
            if let Some(i) = next_work(lane, range.start, range.end) {
                endpoints.push(Reverse((lane.start_ns(i).max(lo), lanes.len(), i, false)));
                lanes.push((queue, depth as u16, lane, range.end));
            }
        }
    }
    let first = endpoints.peek().map_or(0, |e| e.0.0);
    let mut last = first;
    let (mut active, mut total_active_ns, mut total_bubble_ns, mut overlap_ns) = (0usize, 0, 0, 0);
    let mut active_class = [0usize; 3];
    let mut observed = [false; 3];
    let mut pair_overlap = [0u64; 3];
    while let Some(Reverse((ts, lane_idx, i, end))) = endpoints.pop() {
        let dt = ts.saturating_sub(last);
        if dt > 0 && active >= 2 {
            for (j, (a, b, _)) in QUEUE_PAIRS.iter().copied().enumerate() {
                if active_class[a] > 0 && active_class[b] > 0 {
                    pair_overlap[j] += dt;
                }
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
        let (queue, depth, lane, range_end) = lanes[lane_idx];
        let queue = &mut queues[queue];
        let name_id = lane.name_id(i);
        if end {
            queue.busy_lanes -= 1;
            if queue.busy_lanes == 0 {
                active -= 1;
                queue.previous = Some((ts, name_id));
                if let Some(class) = queue.class {
                    active_class[class] -= 1;
                }
            }
            if let Some(j) = next_work(lane, i + 1, range_end) {
                endpoints.push(Reverse((lane.start_ns(j).max(lo), lane_idx, j, false)));
            }
        } else {
            if queue.busy_lanes == 0 {
                if let Some((start, prev)) = queue.previous
                    && ts > start
                    && ts - start >= min_gap_ns
                {
                    track_gap_count += 1;
                    if include_details {
                        bubbles.push(GpuBubble {
                            track_id: queue.id,
                            track_name: queue.name.to_owned(),
                            depth,
                            start_ns: start,
                            end_ns: ts,
                            duration_ns: ts - start,
                            prev_slice_name: session
                                .strings
                                .get(prev)
                                .unwrap_or("Unknown")
                                .to_owned(),
                            next_slice_name: session
                                .strings
                                .get(name_id)
                                .unwrap_or("Unknown")
                                .to_owned(),
                        });
                    }
                }
                active += 1;
                if let Some(class) = queue.class {
                    active_class[class] += 1;
                    observed[class] = true;
                }
            }
            queue.busy_lanes += 1;
            endpoints.push(Reverse((lane.end_ns(i).min(hi), lane_idx, i, true)));
        }
    }
    bubbles.sort_unstable_by_key(|b| (b.start_ns, b.track_id));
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
