use std::ops::Range;

use insights_model::{StringId, TraceSession, Track, TrackDomain};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

const PARALLEL_SLICE_THRESHOLD: usize = 32_768;
const PARALLEL_DURATION_THRESHOLD: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerStatistics {
    pub mean_ns: f64,
    pub min_ns: u64,
    pub max_ns: u64,
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub call_count: u64,
}

/// Compact derived marker summary scoped to a single [`TrackDomain`] with precomputed percentiles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerSummary {
    pub domain: TrackDomain,
    pub path: Vec<String>,
    pub self_time_ns: u64,
    pub inclusive_time_ns: u64,
    pub stats: MarkerStatistics,
}

struct MarkerAccumulator {
    self_time_ns: u64,
    inclusive_time_ns: u64,
    min_ns: u64,
    max_ns: u64,
    durations_ns: Vec<u64>,
}

impl Default for MarkerAccumulator {
    fn default() -> Self {
        Self {
            self_time_ns: 0,
            inclusive_time_ns: 0,
            min_ns: u64::MAX,
            max_ns: 0,
            durations_ns: Vec::new(),
        }
    }
}

enum TrieChildren {
    Empty,
    One(StringId, u32),
    Small(Vec<(StringId, u32)>),
    Map(Box<FxHashMap<StringId, u32>>),
}

impl TrieChildren {
    #[inline]
    fn get(&self, key: StringId) -> Option<u32> {
        match self {
            Self::Empty => None,
            Self::One(k, v) => (*k == key).then_some(*v),
            Self::Small(items) => items.iter().find(|(k, _)| *k == key).map(|(_, v)| *v),
            Self::Map(map) => map.get(&key).copied(),
        }
    }

    #[inline]
    fn insert(&mut self, key: StringId, val: u32) {
        match self {
            Self::Empty => *self = Self::One(key, val),
            Self::One(k0, v0) => {
                *self = Self::Small(vec![(*k0, *v0), (key, val)]);
            }
            Self::Small(items) => {
                if items.len() >= 8 {
                    let mut map =
                        FxHashMap::with_capacity_and_hasher(items.len() + 4, Default::default());
                    for &(k, v) in items.iter() {
                        map.insert(k, v);
                    }
                    map.insert(key, val);
                    *self = Self::Map(Box::new(map));
                } else {
                    items.push((key, val));
                }
            }
            Self::Map(map) => {
                map.insert(key, val);
            }
        }
    }
}

struct TrieNode {
    domain: TrackDomain,
    name_id: StringId,
    parent: Option<u32>,
    children: TrieChildren,
    acc: MarkerAccumulator,
}

#[derive(Default)]
struct MarkerTrie {
    nodes: Vec<TrieNode>,
    cpu_roots: FxHashMap<StringId, u32>,
    gpu_roots: FxHashMap<StringId, u32>,
    other_roots: FxHashMap<StringId, u32>,
}

impl MarkerTrie {
    #[inline]
    fn root_child(&mut self, domain: TrackDomain, name_id: StringId) -> u32 {
        let roots = match domain {
            TrackDomain::Cpu => &mut self.cpu_roots,
            TrackDomain::Gpu => &mut self.gpu_roots,
            TrackDomain::Other => &mut self.other_roots,
        };
        if let Some(&id) = roots.get(&name_id) {
            return id;
        }
        let id = u32::try_from(self.nodes.len()).expect("marker trie exceeds u32::MAX nodes");
        self.nodes.push(TrieNode {
            domain,
            name_id,
            parent: None,
            children: TrieChildren::Empty,
            acc: MarkerAccumulator::default(),
        });
        roots.insert(name_id, id);
        id
    }

    #[inline]
    fn child(&mut self, parent_id: u32, domain: TrackDomain, name_id: StringId) -> u32 {
        if let Some(id) = self.nodes[parent_id as usize].children.get(name_id) {
            return id;
        }
        let id = u32::try_from(self.nodes.len()).expect("marker trie exceeds u32::MAX nodes");
        self.nodes.push(TrieNode {
            domain,
            name_id,
            parent: Some(parent_id),
            children: TrieChildren::Empty,
            acc: MarkerAccumulator::default(),
        });
        self.nodes[parent_id as usize].children.insert(name_id, id);
        id
    }

    #[inline]
    fn record(&mut self, node_id: u32, dur_ns: u64, child_time_ns: u64) {
        let acc = &mut self.nodes[node_id as usize].acc;
        acc.inclusive_time_ns = acc.inclusive_time_ns.saturating_add(dur_ns);
        acc.self_time_ns = acc
            .self_time_ns
            .saturating_add(dur_ns.saturating_sub(child_time_ns));
        if dur_ns < acc.min_ns {
            acc.min_ns = dur_ns;
        }
        if dur_ns > acc.max_ns {
            acc.max_ns = dur_ns;
        }
        acc.durations_ns.push(dur_ns);
    }

    fn merge(&mut self, mut other: MarkerTrie) {
        if other.nodes.is_empty() {
            return;
        }
        if self.nodes.is_empty() {
            *self = other;
            return;
        }
        let mut remap = vec![0_u32; other.nodes.len()];
        for (idx, node) in other.nodes.iter_mut().enumerate() {
            let dst_id = match node.parent {
                None => self.root_child(node.domain, node.name_id),
                Some(parent_idx) => {
                    let dst_parent = remap[parent_idx as usize];
                    self.child(dst_parent, node.domain, node.name_id)
                }
            };
            remap[idx] = dst_id;
            let dst = &mut self.nodes[dst_id as usize].acc;
            let src = &mut node.acc;
            dst.inclusive_time_ns = dst.inclusive_time_ns.saturating_add(src.inclusive_time_ns);
            dst.self_time_ns = dst.self_time_ns.saturating_add(src.self_time_ns);
            if src.min_ns < dst.min_ns {
                dst.min_ns = src.min_ns;
            }
            if src.max_ns > dst.max_ns {
                dst.max_ns = src.max_ns;
            }
            if dst.durations_ns.is_empty() {
                std::mem::swap(&mut dst.durations_ns, &mut src.durations_ns);
            } else {
                dst.durations_ns.extend_from_slice(&src.durations_ns);
            }
        }
    }

    fn resolve_path(&self, node_id: u32, session: &TraceSession) -> Vec<String> {
        let mut ids = Vec::new();
        let mut cursor = Some(node_id);
        while let Some(id) = cursor {
            let node = &self.nodes[id as usize];
            ids.push(node.name_id);
            cursor = node.parent;
        }
        ids.reverse();
        ids.into_iter()
            .map(|id| session.strings.get(id).unwrap_or("Unknown").to_owned())
            .collect()
    }
}

fn accumulate_track(
    trie: &mut MarkerTrie,
    track: &Track,
    ranges: &[Range<usize>],
    time_range: Option<(u64, u64)>,
) {
    let domain = track.domain();
    let lane_count = track.lanes.len();
    let clipped_span = |start_ns: u64, end_ns: u64| -> (u64, u64) {
        match time_range {
            Some((t0, t1)) => (start_ns.max(t0), end_ns.min(t1)),
            None => (start_ns, end_ns),
        }
    };

    // Only allocate child_times for depths that actually have non-empty children below them.
    let mut child_times: Vec<Vec<u64>> = (0..lane_count)
        .map(|depth| {
            if depth + 1 < lane_count && !ranges[depth + 1].is_empty() {
                vec![0_u64; ranges[depth].len()]
            } else {
                Vec::new()
            }
        })
        .collect();

    // Bottom-up pass: accumulate clipped child durations into enclosing parent slices.
    for depth in (1..lane_count).rev() {
        let parent_range = &ranges[depth - 1];
        let child_range = &ranges[depth];
        if parent_range.is_empty() || child_range.is_empty() {
            continue;
        }
        let parents = &track.lanes[depth - 1].slices[parent_range.clone()];
        let children = &track.lanes[depth].slices[child_range.clone()];
        let parent_child_times = &mut child_times[depth - 1];
        let mut parent_idx = 0;
        for child in children {
            let child_end = child.end_ns();
            while parent_idx < parents.len()
                && insights_model::DepthLane::parent_precedes_child(&parents[parent_idx], child)
            {
                parent_idx += 1;
            }
            if parent_idx < parents.len()
                && insights_model::DepthLane::contains_child(&parents[parent_idx], child)
            {
                let (cs, ce) = clipped_span(child.start_ns, child_end);
                let dur = ce.saturating_sub(cs);
                parent_child_times[parent_idx] = parent_child_times[parent_idx].saturating_add(dur);
            }
        }
    }

    // Top-down pass: resolve Trie node IDs without allocating path vectors per slice.
    let mut parent_nodes: Vec<u32> = Vec::new();
    for depth in 0..lane_count {
        let range = &ranges[depth];
        let slices = &track.lanes[depth].slices[range.clone()];
        let need_nodes = depth + 1 < lane_count && !ranges[depth + 1].is_empty();
        let mut current_nodes = if need_nodes {
            Vec::with_capacity(slices.len())
        } else {
            Vec::new()
        };
        let depth_child_times = &child_times[depth];

        if depth == 0 {
            for (index, slice) in slices.iter().enumerate() {
                let node_id = trie.root_child(domain, slice.name_id);
                let (s, e) = clipped_span(slice.start_ns, slice.end_ns());
                let dur = e.saturating_sub(s);
                let child_time = depth_child_times.get(index).copied().unwrap_or(0);
                trie.record(node_id, dur, child_time);
                if need_nodes {
                    current_nodes.push(node_id);
                }
            }
        } else {
            let parent_range = &ranges[depth - 1];
            let parents = &track.lanes[depth - 1].slices[parent_range.clone()];
            let mut parent_idx = 0;
            for (index, slice) in slices.iter().enumerate() {
                let slice_end = slice.end_ns();
                while parent_idx < parents.len()
                    && insights_model::DepthLane::parent_precedes_child(&parents[parent_idx], slice)
                {
                    parent_idx += 1;
                }
                let node_id = if parent_idx < parents.len()
                    && insights_model::DepthLane::contains_child(&parents[parent_idx], slice)
                {
                    trie.child(parent_nodes[parent_idx], domain, slice.name_id)
                } else {
                    trie.root_child(domain, slice.name_id)
                };
                let (s, e) = clipped_span(slice.start_ns, slice_end);
                let dur = e.saturating_sub(s);
                let child_time = depth_child_times.get(index).copied().unwrap_or(0);
                trie.record(node_id, dur, child_time);
                if need_nodes {
                    current_nodes.push(node_id);
                }
            }
        }
        parent_nodes = current_nodes;
    }
}

/// Derives hierarchical marker summaries uniformly from `session.tracks` without retaining
/// per-call duration vectors in memory.
pub fn summarize_markers(session: &TraceSession) -> Vec<MarkerSummary> {
    summarize_markers_in_range(session, None, None)
}

/// Derives hierarchical marker summaries isolated by [`TrackDomain`], optionally clipped to
/// `time_range` and filtered to a single domain.
pub fn summarize_markers_in_range(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
    domain_filter: Option<TrackDomain>,
) -> Vec<MarkerSummary> {
    if let Some((t_start, t_end)) = time_range
        && t_start >= t_end
    {
        return Vec::new();
    }

    let mut work: Vec<(&Track, Vec<Range<usize>>)> = Vec::with_capacity(session.tracks.len());
    let mut total_slices = 0usize;
    for track in &session.tracks {
        let domain = track.domain();
        if domain_filter.is_some_and(|filter| filter != domain) || track.lanes.is_empty() {
            continue;
        }
        let ranges: Vec<Range<usize>> = track
            .lanes
            .iter()
            .map(|lane| match time_range {
                Some((t0, t1)) => lane.interval_range(t0, t1),
                None => 0..lane.slices.len(),
            })
            .collect();
        let track_slices: usize = ranges.iter().map(Range::len).sum();
        if track_slices == 0 {
            continue;
        }
        total_slices += track_slices;
        work.push((track, ranges));
    }

    let mut trie = if work.len() >= 2 && total_slices >= PARALLEL_SLICE_THRESHOLD {
        let local_tries: Vec<MarkerTrie> = work
            .par_iter()
            .map(|(track, ranges)| {
                let mut local = MarkerTrie::default();
                accumulate_track(&mut local, track, ranges, time_range);
                local
            })
            .collect();
        let mut merged = MarkerTrie::default();
        for local in local_tries {
            merged.merge(local);
        }
        merged
    } else {
        let mut single = MarkerTrie::default();
        for (track, ranges) in &work {
            accumulate_track(&mut single, track, ranges, time_range);
        }
        single
    };

    let paths: Vec<Vec<String>> = (0..trie.nodes.len())
        .map(|node_idx| trie.resolve_path(node_idx as u32, session))
        .collect();

    let finalize_node = |node: &mut TrieNode, path: Vec<String>| -> MarkerSummary {
        let call_count = node.acc.durations_ns.len() as u64;
        let mean_ns = if call_count == 0 {
            0.0
        } else {
            node.acc.inclusive_time_ns as f64 / call_count as f64
        };
        let min_ns = if call_count == 0 { 0 } else { node.acc.min_ns };
        let max_ns = node.acc.max_ns;
        let (p50_ns, p95_ns, p99_ns) = select_percentiles(&mut node.acc.durations_ns);
        let self_time_ns = node.acc.self_time_ns;
        let inclusive_time_ns = node.acc.inclusive_time_ns;
        let domain = node.domain;
        // Release raw duration storage immediately after percentiles are computed.
        node.acc.durations_ns = Vec::new();
        MarkerSummary {
            domain,
            path,
            self_time_ns,
            inclusive_time_ns,
            stats: MarkerStatistics {
                mean_ns,
                min_ns,
                max_ns,
                p50_ns,
                p95_ns,
                p99_ns,
                call_count,
            },
        }
    };

    let mut summaries: Vec<MarkerSummary> =
        if total_slices >= PARALLEL_DURATION_THRESHOLD && trie.nodes.len() >= 4 {
            trie.nodes
                .par_iter_mut()
                .zip(paths.into_par_iter())
                .map(|(node, path)| finalize_node(node, path))
                .collect()
        } else {
            trie.nodes
                .iter_mut()
                .zip(paths)
                .map(|(node, path)| finalize_node(node, path))
                .collect()
        };

    summaries.sort_unstable_by(|left, right| {
        right
            .stats
            .mean_ns
            .total_cmp(&left.stats.mean_ns)
            .then_with(|| left.domain.cmp(&right.domain))
            .then_with(|| left.path.cmp(&right.path))
    });
    summaries
}

#[inline]
fn percentile_index(len: usize, pct: usize) -> usize {
    let rank = (pct * len).div_ceil(100).max(1);
    rank.saturating_sub(1).min(len - 1)
}

/// Computes `(p50, p95, p99)` in O(N) using descending quickselect, matching `percentile`
/// over a fully sorted slice bit-for-bit.
pub(crate) fn select_percentiles(durations: &mut [u64]) -> (u64, u64, u64) {
    let len = durations.len();
    if len == 0 {
        return (0, 0, 0);
    }
    let idx50 = percentile_index(len, 50);
    let idx95 = percentile_index(len, 95);
    let idx99 = percentile_index(len, 99);

    let (_, &mut p99, _) = durations.select_nth_unstable(idx99);
    let p95 = if idx95 == idx99 {
        p99
    } else {
        *durations[..idx99].select_nth_unstable(idx95).1
    };
    let p50 = if idx50 == idx95 {
        p95
    } else {
        *durations[..idx95].select_nth_unstable(idx50).1
    };
    (p50, p95, p99)
}

/// Nearest-rank percentile over a pre-sorted slice of nanosecond durations.
pub fn percentile(sorted_values: &[u64], pct: usize) -> u64 {
    if sorted_values.is_empty() {
        return 0;
    }
    sorted_values[percentile_index(sorted_values.len(), pct)]
}
