//! Unified preorder call-graph arena backed by compact HDR preview histograms
//! and optional on-demand exact quantiles.

use std::ops::Range;

use insights_model::{DepthLane, StringId, TraceSession, Track, TrackDomain, TrackId};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::histogram::DurationHistogram;
use crate::markers::{MarkerStatistics, MarkerSummary, select_percentiles};

pub type CallNodeId = u32;

const PARALLEL_SLICE_THRESHOLD: usize = 32_768;
const PARALLEL_QUANTILE_THRESHOLD: usize = 16_384;

#[derive(Clone, Debug)]
pub struct CallNode {
    pub domain: TrackDomain,
    pub name_id: StringId,
    pub parent: Option<CallNodeId>,
    pub depth: u16,
    /// Exclusive preorder index of this node's subtree for O(1) collapse skipping.
    pub subtree_end: u32,
    pub has_children: bool,
    pub call_count: u64,
    pub inclusive_time_ns: u64,
    pub self_time_ns: u64,
    pub min_ns: u64,
    pub max_ns: u64,
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub quantiles_exact: bool,
    pub first_sample: Option<(TrackId, u16, usize)>,
}

/// Exact `(p50_ns, p95_ns, p99_ns)` indexed by [`CallNodeId`].
#[derive(Clone, Debug, Default)]
pub struct ExactQuantiles {
    pub by_node: Vec<(u64, u64, u64)>,
}

impl ExactQuantiles {
    #[inline]
    pub fn get(&self, id: CallNodeId) -> Option<(u64, u64, u64)> {
        self.by_node.get(id as usize).copied()
    }
}

/// Preorder arena of aggregated call paths across all timed tracks.
#[derive(Clone, Debug, Default)]
pub struct CallGraph {
    pub nodes: Vec<CallNode>,
    pub roots: Vec<CallNodeId>,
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

    fn push_ids(&self, out: &mut Vec<u32>) {
        match self {
            Self::Empty => {}
            Self::One(_, v) => out.push(*v),
            Self::Small(items) => out.extend(items.iter().map(|(_, v)| *v)),
            Self::Map(map) => out.extend(map.values().copied()),
        }
    }
}

trait DurationSink: Send + Default {
    const PARALLEL_FINALIZE: bool;

    fn record(&mut self, dur_ns: u64);
    fn merge(&mut self, other: Self);
    fn finalize(&mut self) -> (u64, u64, u64, bool);
}

#[derive(Default)]
struct HdrSink(DurationHistogram);

impl DurationSink for HdrSink {
    const PARALLEL_FINALIZE: bool = false;

    #[inline]
    fn record(&mut self, dur_ns: u64) {
        self.0.record(dur_ns);
    }

    #[inline]
    fn merge(&mut self, other: Self) {
        self.0.merge(other.0);
    }

    #[inline]
    fn finalize(&mut self) -> (u64, u64, u64, bool) {
        let exact = self.0.is_exact();
        let (p50, p95, p99) = self.0.quantiles_p50_p95_p99();
        (p50, p95, p99, exact)
    }
}

#[derive(Default)]
struct ExactSink(Vec<u64>);

impl DurationSink for ExactSink {
    const PARALLEL_FINALIZE: bool = true;

    #[inline]
    fn record(&mut self, dur_ns: u64) {
        self.0.push(dur_ns);
    }

    #[inline]
    fn merge(&mut self, other: Self) {
        if self.0.is_empty() {
            self.0 = other.0;
        } else {
            self.0.extend_from_slice(&other.0);
        }
    }

    #[inline]
    fn finalize(&mut self) -> (u64, u64, u64, bool) {
        let (p50, p95, p99) = select_percentiles(&mut self.0);
        drop(std::mem::take(&mut self.0));
        (p50, p95, p99, true)
    }
}

struct NodeAcc<S: DurationSink> {
    call_count: u64,
    self_time_ns: u64,
    inclusive_time_ns: u64,
    min_ns: u64,
    max_ns: u64,
    first_sample: Option<(TrackId, u16, usize)>,
    durations: S,
}

impl<S: DurationSink> Default for NodeAcc<S> {
    fn default() -> Self {
        Self {
            call_count: 0,
            self_time_ns: 0,
            inclusive_time_ns: 0,
            min_ns: u64::MAX,
            max_ns: 0,
            first_sample: None,
            durations: S::default(),
        }
    }
}

struct TrieNode<S: DurationSink> {
    domain: TrackDomain,
    name_id: StringId,
    parent: Option<u32>,
    children: TrieChildren,
    acc: NodeAcc<S>,
}

struct CallTrie<S: DurationSink> {
    nodes: Vec<TrieNode<S>>,
    cpu_roots: FxHashMap<StringId, u32>,
    gpu_roots: FxHashMap<StringId, u32>,
    other_roots: FxHashMap<StringId, u32>,
}

impl<S: DurationSink> Default for CallTrie<S> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            cpu_roots: FxHashMap::default(),
            gpu_roots: FxHashMap::default(),
            other_roots: FxHashMap::default(),
        }
    }
}

impl<S: DurationSink> CallTrie<S> {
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
        let id = u32::try_from(self.nodes.len()).expect("call graph exceeds u32::MAX nodes");
        self.nodes.push(TrieNode {
            domain,
            name_id,
            parent: None,
            children: TrieChildren::Empty,
            acc: NodeAcc::default(),
        });
        roots.insert(name_id, id);
        id
    }

    #[inline]
    fn child(&mut self, parent_id: u32, domain: TrackDomain, name_id: StringId) -> u32 {
        if let Some(id) = self.nodes[parent_id as usize].children.get(name_id) {
            return id;
        }
        let id = u32::try_from(self.nodes.len()).expect("call graph exceeds u32::MAX nodes");
        self.nodes.push(TrieNode {
            domain,
            name_id,
            parent: Some(parent_id),
            children: TrieChildren::Empty,
            acc: NodeAcc::default(),
        });
        self.nodes[parent_id as usize].children.insert(name_id, id);
        id
    }

    #[inline]
    fn record(
        &mut self,
        node_id: u32,
        dur_ns: u64,
        child_time_ns: u64,
        sample: (TrackId, u16, usize),
    ) {
        let acc = &mut self.nodes[node_id as usize].acc;
        acc.call_count = acc.call_count.saturating_add(1);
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
        if acc.first_sample.is_none() {
            acc.first_sample = Some(sample);
        }
        acc.durations.record(dur_ns);
    }

    fn merge(&mut self, other: CallTrie<S>) {
        if other.nodes.is_empty() {
            return;
        }
        if self.nodes.is_empty() {
            *self = other;
            return;
        }
        let mut remap = vec![0_u32; other.nodes.len()];
        for (idx, node) in other.nodes.into_iter().enumerate() {
            let dst_id = match node.parent {
                None => self.root_child(node.domain, node.name_id),
                Some(parent_idx) => {
                    let dst_parent = remap[parent_idx as usize];
                    self.child(dst_parent, node.domain, node.name_id)
                }
            };
            remap[idx] = dst_id;
            let dst = &mut self.nodes[dst_id as usize].acc;
            let src = node.acc;
            dst.call_count = dst.call_count.saturating_add(src.call_count);
            dst.inclusive_time_ns = dst.inclusive_time_ns.saturating_add(src.inclusive_time_ns);
            dst.self_time_ns = dst.self_time_ns.saturating_add(src.self_time_ns);
            if src.min_ns < dst.min_ns {
                dst.min_ns = src.min_ns;
            }
            if src.max_ns > dst.max_ns {
                dst.max_ns = src.max_ns;
            }
            if dst.first_sample.is_none() {
                dst.first_sample = src.first_sample;
            }
            dst.durations.merge(src.durations);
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

    fn into_marker_summaries_by_mean(
        mut self,
        session: &TraceSession,
        total_slices: usize,
    ) -> Vec<MarkerSummary> {
        let count = self.nodes.len();
        if count == 0 {
            return Vec::new();
        }
        let paths: Vec<Vec<String>> = (0..count)
            .map(|idx| self.resolve_path(idx as u32, session))
            .collect();

        let finalize_node = |node: &mut TrieNode<S>, path: Vec<String>| -> MarkerSummary {
            let call_count = node.acc.call_count;
            let mean_ns = if call_count == 0 {
                0.0
            } else {
                node.acc.inclusive_time_ns as f64 / call_count as f64
            };
            let min_ns = if call_count == 0 { 0 } else { node.acc.min_ns };
            let max_ns = node.acc.max_ns;
            let (p50_ns, p95_ns, p99_ns, _) = node.acc.durations.finalize();
            MarkerSummary {
                domain: node.domain,
                path,
                self_time_ns: node.acc.self_time_ns,
                inclusive_time_ns: node.acc.inclusive_time_ns,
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
            if S::PARALLEL_FINALIZE && total_slices >= PARALLEL_QUANTILE_THRESHOLD && count >= 4 {
                self.nodes
                    .par_iter_mut()
                    .zip(paths.into_par_iter())
                    .map(|(node, path)| finalize_node(node, path))
                    .collect()
            } else {
                self.nodes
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

    fn into_preorder_graph(mut self, session: &TraceSession, total_slices: usize) -> CallGraph {
        let count = self.nodes.len();
        if count == 0 {
            return CallGraph::default();
        }

        // Compute quantiles in parallel only for exact sorting; HDR bucket scans are tiny.
        let quantiles: Vec<(u64, u64, u64, bool)> =
            if S::PARALLEL_FINALIZE && total_slices >= PARALLEL_QUANTILE_THRESHOLD && count >= 4 {
                self.nodes
                    .par_iter_mut()
                    .map(|node| node.acc.durations.finalize())
                    .collect()
            } else {
                self.nodes
                    .iter_mut()
                    .map(|node| node.acc.durations.finalize())
                    .collect()
            };

        let mut domain_roots = [
            (
                TrackDomain::Cpu,
                self.cpu_roots.into_values().collect::<Vec<_>>(),
            ),
            (
                TrackDomain::Gpu,
                self.gpu_roots.into_values().collect::<Vec<_>>(),
            ),
            (
                TrackDomain::Other,
                self.other_roots.into_values().collect::<Vec<_>>(),
            ),
        ];

        let mut out_nodes = Vec::with_capacity(count);
        let mut out_roots = Vec::new();
        let mut child_buf = Vec::new();

        for (_, root_ids) in &mut domain_roots {
            root_ids.sort_unstable_by(|&a, &b| {
                self.nodes[b as usize]
                    .acc
                    .inclusive_time_ns
                    .cmp(&self.nodes[a as usize].acc.inclusive_time_ns)
                    .then_with(|| {
                        let na = session
                            .strings
                            .get(self.nodes[a as usize].name_id)
                            .unwrap_or("");
                        let nb = session
                            .strings
                            .get(self.nodes[b as usize].name_id)
                            .unwrap_or("");
                        na.cmp(nb)
                    })
            });
            for &root_id in root_ids.iter() {
                let preorder_id = out_nodes.len() as CallNodeId;
                out_roots.push(preorder_id);
                emit_preorder(
                    &self.nodes,
                    &quantiles,
                    session,
                    root_id,
                    None,
                    0,
                    &mut child_buf,
                    &mut out_nodes,
                );
            }
        }

        CallGraph {
            nodes: out_nodes,
            roots: out_roots,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_preorder<S: DurationSink>(
    trie_nodes: &[TrieNode<S>],
    quantiles: &[(u64, u64, u64, bool)],
    session: &TraceSession,
    trie_id: u32,
    parent: Option<CallNodeId>,
    depth: u16,
    child_buf: &mut Vec<u32>,
    out_nodes: &mut Vec<CallNode>,
) {
    let node = &trie_nodes[trie_id as usize];
    let (p50_ns, p95_ns, p99_ns, quantiles_exact) = quantiles[trie_id as usize];
    let out_id = out_nodes.len() as CallNodeId;
    let start_idx = child_buf.len();
    node.children.push_ids(child_buf);
    let has_children = child_buf.len() > start_idx;
    if has_children {
        child_buf[start_idx..].sort_unstable_by(|&a, &b| {
            trie_nodes[b as usize]
                .acc
                .inclusive_time_ns
                .cmp(&trie_nodes[a as usize].acc.inclusive_time_ns)
                .then_with(|| {
                    let na = session
                        .strings
                        .get(trie_nodes[a as usize].name_id)
                        .unwrap_or("");
                    let nb = session
                        .strings
                        .get(trie_nodes[b as usize].name_id)
                        .unwrap_or("");
                    na.cmp(nb)
                })
        });
    }

    let call_count = node.acc.call_count;
    out_nodes.push(CallNode {
        domain: node.domain,
        name_id: node.name_id,
        parent,
        depth,
        subtree_end: out_id + 1,
        has_children,
        call_count,
        inclusive_time_ns: node.acc.inclusive_time_ns,
        self_time_ns: node.acc.self_time_ns,
        min_ns: if call_count == 0 { 0 } else { node.acc.min_ns },
        max_ns: node.acc.max_ns,
        p50_ns,
        p95_ns,
        p99_ns,
        quantiles_exact,
        first_sample: node.acc.first_sample,
    });

    if has_children {
        let mut idx = start_idx;
        let end_idx = child_buf.len();
        while idx < end_idx {
            let cid = child_buf[idx];
            idx += 1;
            emit_preorder(
                trie_nodes,
                quantiles,
                session,
                cid,
                Some(out_id),
                depth.saturating_add(1),
                child_buf,
                out_nodes,
            );
        }
        child_buf.truncate(start_idx);
    }
    out_nodes[out_id as usize].subtree_end = out_nodes.len() as u32;
}

type TrackWork<'a> = Vec<(&'a Track, Vec<Range<usize>>)>;

fn collect_work(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
    domain_filter: Option<TrackDomain>,
) -> (TrackWork<'_>, usize) {
    let mut work: Vec<(&Track, Vec<Range<usize>>)> = Vec::with_capacity(session.tracks.len());
    let mut total_slices = 0usize;
    for track in &session.tracks {
        let domain = track.domain();
        if domain_filter.is_some_and(|filter| filter != domain)
            || track.lanes().is_empty()
            || track.is_sample()
        {
            continue;
        }
        let ranges: Vec<Range<usize>> = track
            .lanes()
            .iter()
            .map(|lane| match time_range {
                Some((t0, t1)) => lane.interval_range(t0, t1),
                None => 0..lane.len(),
            })
            .collect();
        let track_slices: usize = ranges.iter().map(Range::len).sum();
        if track_slices == 0 {
            continue;
        }
        total_slices += track_slices;
        work.push((track, ranges));
    }
    (work, total_slices)
}

fn accumulate_track<S: DurationSink>(
    trie: &mut CallTrie<S>,
    track: &Track,
    ranges: &[Range<usize>],
    time_range: Option<(u64, u64)>,
) {
    let domain = track.domain();
    let track_id = track.id;
    let lanes = track.lanes();
    let lane_count = lanes.len();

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
        let child_lane = &lanes[depth];
        let c_range = &ranges[depth];
        if c_range.is_empty() {
            continue;
        }
        let parent_lane = &lanes[depth - 1];
        let p_range = &ranges[depth - 1];
        let p_len = p_range.len();
        if p_len == 0 {
            continue;
        }
        let c_starts = &child_lane.starts()[c_range.clone()];
        let c_ends = &child_lane.ends()[c_range.clone()];
        let out_times = &mut child_times[depth - 1];

        if !child_lane.parent_indices.is_empty() {
            let p_indices = &child_lane.parent_indices[c_range.clone()];
            let p_start_idx = p_range.start;
            let p_end_idx = p_range.end;
            match time_range {
                Some((t0, t1)) => {
                    for i in 0..c_starts.len() {
                        let parent = p_indices[i];
                        if parent >= p_start_idx && parent < p_end_idx {
                            let s = c_starts[i].max(t0);
                            let e = c_ends[i].min(t1);
                            let total = &mut out_times[parent - p_start_idx];
                            *total = total.saturating_add(e.saturating_sub(s));
                        }
                    }
                }
                None => {
                    for i in 0..c_starts.len() {
                        let parent = p_indices[i];
                        if parent >= p_start_idx && parent < p_end_idx {
                            let total = &mut out_times[parent - p_start_idx];
                            *total = total.saturating_add(c_ends[i].saturating_sub(c_starts[i]));
                        }
                    }
                }
            }
        } else {
            let p_starts = &parent_lane.starts()[p_range.clone()];
            let p_ends = &parent_lane.ends()[p_range.clone()];
            let mut cursor = 0_usize;
            match time_range {
                Some((t0, t1)) => {
                    for i in 0..c_starts.len() {
                        let cs = c_starts[i];
                        let ce = c_ends[i];
                        while cursor < p_len
                            && DepthLane::parent_precedes_child(
                                p_starts[cursor],
                                p_ends[cursor],
                                cs,
                                ce,
                            )
                        {
                            cursor += 1;
                        }
                        if cursor < p_len
                            && DepthLane::contains_child(p_starts[cursor], p_ends[cursor], cs, ce)
                        {
                            let s = cs.max(t0);
                            let e = ce.min(t1);
                            let total = &mut out_times[cursor];
                            *total = total.saturating_add(e.saturating_sub(s));
                        }
                    }
                }
                None => {
                    for i in 0..c_starts.len() {
                        let cs = c_starts[i];
                        let ce = c_ends[i];
                        while cursor < p_len
                            && DepthLane::parent_precedes_child(
                                p_starts[cursor],
                                p_ends[cursor],
                                cs,
                                ce,
                            )
                        {
                            cursor += 1;
                        }
                        if cursor < p_len
                            && DepthLane::contains_child(p_starts[cursor], p_ends[cursor], cs, ce)
                        {
                            let total = &mut out_times[cursor];
                            *total = total.saturating_add(ce.saturating_sub(cs));
                        }
                    }
                }
            }
        }
    }

    // Top-down pass: resolve Trie node IDs directly from pre-sliced SoA columns.
    let mut parent_nodes: Vec<u32> = Vec::new();
    for depth in 0..lane_count {
        let lane = &lanes[depth];
        let range = &ranges[depth];
        let len = range.len();
        if len == 0 {
            parent_nodes.clear();
            continue;
        }
        let need_nodes = depth + 1 < lane_count && !ranges[depth + 1].is_empty();
        let mut current_nodes = if need_nodes {
            Vec::with_capacity(len)
        } else {
            Vec::new()
        };
        let c_starts = &lane.starts()[range.clone()];
        let c_ends = &lane.ends()[range.clone()];
        let c_names = &lane.name_ids()[range.clone()];
        let depth_child_times = &child_times[depth];
        let depth_u16 = depth as u16;
        let base_slice_idx = range.start;

        if depth == 0 {
            match time_range {
                Some((t0, t1)) => {
                    for i in 0..len {
                        let node_id = trie.root_child(domain, c_names[i]);
                        let dur = c_ends[i].min(t1).saturating_sub(c_starts[i].max(t0));
                        let child_time = depth_child_times.get(i).copied().unwrap_or(0);
                        trie.record(node_id, dur, child_time, (track_id, 0, base_slice_idx + i));
                        if need_nodes {
                            current_nodes.push(node_id);
                        }
                    }
                }
                None => {
                    for i in 0..len {
                        let node_id = trie.root_child(domain, c_names[i]);
                        let dur = c_ends[i].saturating_sub(c_starts[i]);
                        let child_time = depth_child_times.get(i).copied().unwrap_or(0);
                        trie.record(node_id, dur, child_time, (track_id, 0, base_slice_idx + i));
                        if need_nodes {
                            current_nodes.push(node_id);
                        }
                    }
                }
            }
        } else if !lane.parent_indices.is_empty() {
            let p_range = &ranges[depth - 1];
            let p_start_idx = p_range.start;
            let p_end_idx = p_range.end;
            let p_indices = &lane.parent_indices[range.clone()];
            match time_range {
                Some((t0, t1)) => {
                    for i in 0..len {
                        let parent = p_indices[i];
                        let node_id = if parent >= p_start_idx && parent < p_end_idx {
                            trie.child(parent_nodes[parent - p_start_idx], domain, c_names[i])
                        } else {
                            trie.root_child(domain, c_names[i])
                        };
                        let dur = c_ends[i].min(t1).saturating_sub(c_starts[i].max(t0));
                        let child_time = depth_child_times.get(i).copied().unwrap_or(0);
                        trie.record(
                            node_id,
                            dur,
                            child_time,
                            (track_id, depth_u16, base_slice_idx + i),
                        );
                        if need_nodes {
                            current_nodes.push(node_id);
                        }
                    }
                }
                None => {
                    for i in 0..len {
                        let parent = p_indices[i];
                        let node_id = if parent >= p_start_idx && parent < p_end_idx {
                            trie.child(parent_nodes[parent - p_start_idx], domain, c_names[i])
                        } else {
                            trie.root_child(domain, c_names[i])
                        };
                        let dur = c_ends[i].saturating_sub(c_starts[i]);
                        let child_time = depth_child_times.get(i).copied().unwrap_or(0);
                        trie.record(
                            node_id,
                            dur,
                            child_time,
                            (track_id, depth_u16, base_slice_idx + i),
                        );
                        if need_nodes {
                            current_nodes.push(node_id);
                        }
                    }
                }
            }
        } else {
            let parent_lane = &lanes[depth - 1];
            let p_range = &ranges[depth - 1];
            let p_starts = &parent_lane.starts()[p_range.clone()];
            let p_ends = &parent_lane.ends()[p_range.clone()];
            let p_len = p_starts.len();
            let mut cursor = 0_usize;
            match time_range {
                Some((t0, t1)) => {
                    for i in 0..len {
                        let cs = c_starts[i];
                        let ce = c_ends[i];
                        while cursor < p_len
                            && DepthLane::parent_precedes_child(
                                p_starts[cursor],
                                p_ends[cursor],
                                cs,
                                ce,
                            )
                        {
                            cursor += 1;
                        }
                        let node_id = if cursor < p_len
                            && DepthLane::contains_child(p_starts[cursor], p_ends[cursor], cs, ce)
                        {
                            trie.child(parent_nodes[cursor], domain, c_names[i])
                        } else {
                            trie.root_child(domain, c_names[i])
                        };
                        let dur = ce.min(t1).saturating_sub(cs.max(t0));
                        let child_time = depth_child_times.get(i).copied().unwrap_or(0);
                        trie.record(
                            node_id,
                            dur,
                            child_time,
                            (track_id, depth_u16, base_slice_idx + i),
                        );
                        if need_nodes {
                            current_nodes.push(node_id);
                        }
                    }
                }
                None => {
                    for i in 0..len {
                        let cs = c_starts[i];
                        let ce = c_ends[i];
                        while cursor < p_len
                            && DepthLane::parent_precedes_child(
                                p_starts[cursor],
                                p_ends[cursor],
                                cs,
                                ce,
                            )
                        {
                            cursor += 1;
                        }
                        let node_id = if cursor < p_len
                            && DepthLane::contains_child(p_starts[cursor], p_ends[cursor], cs, ce)
                        {
                            trie.child(parent_nodes[cursor], domain, c_names[i])
                        } else {
                            trie.root_child(domain, c_names[i])
                        };
                        let dur = ce.saturating_sub(cs);
                        let child_time = depth_child_times.get(i).copied().unwrap_or(0);
                        trie.record(
                            node_id,
                            dur,
                            child_time,
                            (track_id, depth_u16, base_slice_idx + i),
                        );
                        if need_nodes {
                            current_nodes.push(node_id);
                        }
                    }
                }
            }
        }
        parent_nodes = current_nodes;
    }
}

fn build_trie<S: DurationSink>(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
    domain_filter: Option<TrackDomain>,
) -> (CallTrie<S>, usize) {
    if let Some((t_start, t_end)) = time_range
        && t_start >= t_end
    {
        return (CallTrie::default(), 0);
    }
    let (work, total_slices) = collect_work(session, time_range, domain_filter);
    if work.is_empty() {
        return (CallTrie::default(), 0);
    }
    let trie = if work.len() >= 2 && total_slices >= PARALLEL_SLICE_THRESHOLD {
        let locals: Vec<CallTrie<S>> = work
            .par_iter()
            .map(|(track, ranges)| {
                let mut local = CallTrie::default();
                accumulate_track(&mut local, track, ranges, time_range);
                local
            })
            .collect();
        let mut merged = CallTrie::default();
        for local in locals {
            merged.merge(local);
        }
        merged
    } else {
        let mut single = CallTrie::default();
        for (track, ranges) in &work {
            accumulate_track(&mut single, track, ranges, time_range);
        }
        single
    };
    (trie, total_slices)
}

impl CallGraph {
    /// Builds a fast preorder call graph using compact HDR preview histograms
    /// (O(1) memory per node beyond 64 samples).
    pub fn build(
        session: &TraceSession,
        time_range: Option<(u64, u64)>,
        domain_filter: Option<TrackDomain>,
    ) -> Self {
        let (trie, total_slices) = build_trie::<HdrSink>(session, time_range, domain_filter);
        trie.into_preorder_graph(session, total_slices)
    }

    /// Builds a preorder call graph with exact `(p50, p95, p99)` quantiles in a single pass.
    pub fn build_exact(
        session: &TraceSession,
        time_range: Option<(u64, u64)>,
        domain_filter: Option<TrackDomain>,
    ) -> Self {
        let (trie, total_slices) = build_trie::<ExactSink>(session, time_range, domain_filter);
        trie.into_preorder_graph(session, total_slices)
    }

    /// Builds exact `MarkerSummary` rows sorted by descending `mean_ns` directly from the trie,
    /// avoiding preorder child sorting and intermediate `CallNode` allocation.
    pub(crate) fn build_marker_summaries_by_mean(
        session: &TraceSession,
        time_range: Option<(u64, u64)>,
        domain_filter: Option<TrackDomain>,
    ) -> Vec<MarkerSummary> {
        let (trie, total_slices) = build_trie::<ExactSink>(session, time_range, domain_filter);
        trie.into_marker_summaries_by_mean(session, total_slices)
    }

    /// Computes exact `(p50, p95, p99)` quantiles only for nodes where `!node.quantiles_exact`.
    pub fn compute_exact_quantiles(
        &self,
        session: &TraceSession,
        time_range: Option<(u64, u64)>,
        domain_filter: Option<TrackDomain>,
    ) -> ExactQuantiles {
        let mut by_node: Vec<(u64, u64, u64)> = self
            .nodes
            .iter()
            .map(|n| (n.p50_ns, n.p95_ns, n.p99_ns))
            .collect();
        let need_exact = self.nodes.iter().any(|n| !n.quantiles_exact);
        if !need_exact {
            return ExactQuantiles { by_node };
        }
        let exact_graph = Self::build_exact(session, time_range, domain_filter);
        let mut lookup: FxHashMap<(TrackDomain, Vec<StringId>), (u64, u64, u64)> =
            FxHashMap::with_capacity_and_hasher(exact_graph.nodes.len(), Default::default());
        let mut path_buf = Vec::new();
        for (idx, node) in exact_graph.nodes.iter().enumerate() {
            if self.nodes.get(idx).is_some_and(|n| {
                n.domain == node.domain
                    && n.name_id == node.name_id
                    && n.call_count == node.call_count
                    && n.parent == node.parent
            }) {
                by_node[idx] = (node.p50_ns, node.p95_ns, node.p99_ns);
            } else {
                exact_graph.path_ids(idx as CallNodeId, &mut path_buf);
                lookup.insert(
                    (node.domain, path_buf.clone()),
                    (node.p50_ns, node.p95_ns, node.p99_ns),
                );
            }
        }
        if !lookup.is_empty() {
            for (idx, node) in self.nodes.iter().enumerate() {
                if !node.quantiles_exact {
                    self.path_ids(idx as CallNodeId, &mut path_buf);
                    if let Some(&q) = lookup.get(&(node.domain, path_buf.clone())) {
                        by_node[idx] = q;
                    }
                }
            }
        }
        ExactQuantiles { by_node }
    }

    pub fn path_ids(&self, id: CallNodeId, out: &mut Vec<StringId>) {
        out.clear();
        let mut cursor = Some(id);
        while let Some(nid) = cursor {
            let node = &self.nodes[nid as usize];
            out.push(node.name_id);
            cursor = node.parent;
        }
        out.reverse();
    }

    pub fn resolve_path(&self, id: CallNodeId, session: &TraceSession) -> Vec<String> {
        let mut ids = Vec::new();
        self.path_ids(id, &mut ids);
        ids.into_iter()
            .map(|sid| session.strings.get(sid).unwrap_or("Unknown").to_owned())
            .collect()
    }

    /// Materializes `MarkerSummary` entries in preorder, optionally applying exact quantiles.
    pub fn to_marker_summaries(
        &self,
        session: &TraceSession,
        exact: Option<&ExactQuantiles>,
    ) -> Vec<MarkerSummary> {
        self.nodes
            .iter()
            .enumerate()
            .map(|(idx, node)| {
                let (p50_ns, p95_ns, p99_ns) = exact
                    .and_then(|eq| eq.get(idx as CallNodeId))
                    .unwrap_or((node.p50_ns, node.p95_ns, node.p99_ns));
                let mean_ns = if node.call_count == 0 {
                    0.0
                } else {
                    node.inclusive_time_ns as f64 / node.call_count as f64
                };
                MarkerSummary {
                    domain: node.domain,
                    path: self.resolve_path(idx as CallNodeId, session),
                    self_time_ns: node.self_time_ns,
                    inclusive_time_ns: node.inclusive_time_ns,
                    stats: MarkerStatistics {
                        mean_ns,
                        min_ns: node.min_ns,
                        max_ns: node.max_ns,
                        p50_ns,
                        p95_ns,
                        p99_ns,
                        call_count: node.call_count,
                    },
                }
            })
            .collect()
    }

    /// Materializes `MarkerSummary` entries sorted by descending `mean_ns` (matching `summarize_markers`).
    pub fn to_marker_summaries_by_mean(&self, session: &TraceSession) -> Vec<MarkerSummary> {
        let mut summaries = self.to_marker_summaries(session, None);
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
}
