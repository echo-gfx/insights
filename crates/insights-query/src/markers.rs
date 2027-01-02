use insights_model::{TraceSession, TrackDomain};
use serde::{Deserialize, Serialize};

use crate::call_graph::CallGraph;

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
    CallGraph::build_marker_summaries_by_mean(session, time_range, domain_filter)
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
