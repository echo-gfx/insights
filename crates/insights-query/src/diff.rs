use insights_model::{TraceSession, TrackDomain};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::markers::{MarkerStatistics, MarkerSummary, summarize_markers};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerDiff {
    pub domain: TrackDomain,
    pub path: Vec<String>,
    pub base: Option<MarkerStatistics>,
    pub head: Option<MarkerStatistics>,
    pub mean_delta_ns: Option<f64>,
    pub mean_delta_percent: Option<f64>,
    pub p95_delta_ns: Option<i64>,
    pub p99_delta_ns: Option<i64>,
    pub call_count_delta: Option<i64>,
}

/// Compares two sessions in O(M) using hash-indexed marker summaries aligned by `(domain, path)`.
pub fn diff_sessions(base: &TraceSession, head: &TraceSession) -> Vec<MarkerDiff> {
    let (base_summaries, head_summaries) =
        rayon::join(|| summarize_markers(base), || summarize_markers(head));
    diff_summaries(&base_summaries, &head_summaries)
}

/// Compares two precomputed marker summary slices in O(M), keeping CPU and GPU paths isolated.
pub fn diff_summaries(base: &[MarkerSummary], head: &[MarkerSummary]) -> Vec<MarkerDiff> {
    let mut head_index: FxHashMap<(TrackDomain, &[String]), usize> =
        FxHashMap::with_capacity_and_hasher(head.len(), Default::default());
    for (idx, summary) in head.iter().enumerate() {
        head_index.insert((summary.domain, summary.path.as_slice()), idx);
    }

    let mut seen_head = vec![false; head.len()];
    let mut diffs = Vec::with_capacity(base.len().max(head.len()));

    for base_summary in base {
        let key = (base_summary.domain, base_summary.path.as_slice());
        let head_stats = head_index.get(&key).map(|&idx| {
            seen_head[idx] = true;
            head[idx].stats
        });
        diffs.push(build_diff(
            base_summary.domain,
            base_summary.path.clone(),
            Some(base_summary.stats),
            head_stats,
        ));
    }

    for (idx, head_summary) in head.iter().enumerate() {
        if !seen_head[idx] {
            diffs.push(build_diff(
                head_summary.domain,
                head_summary.path.clone(),
                None,
                Some(head_summary.stats),
            ));
        }
    }

    diffs.sort_unstable_by(|left, right| {
        right
            .mean_delta_ns
            .unwrap_or(f64::NEG_INFINITY)
            .total_cmp(&left.mean_delta_ns.unwrap_or(f64::NEG_INFINITY))
            .then_with(|| left.domain.cmp(&right.domain))
            .then_with(|| left.path.cmp(&right.path))
    });
    diffs
}

pub(crate) fn build_diff(
    domain: TrackDomain,
    path: Vec<String>,
    base: Option<MarkerStatistics>,
    head: Option<MarkerStatistics>,
) -> MarkerDiff {
    let mean_delta_ns = base
        .zip(head)
        .map(|(before, after)| after.mean_ns - before.mean_ns);
    let mean_delta_percent = base
        .zip(head)
        .filter(|(before, _)| before.mean_ns != 0.0)
        .map(|(before, after)| (after.mean_ns - before.mean_ns) / before.mean_ns * 100.0);
    let p95_delta_ns = base
        .zip(head)
        .map(|(before, after)| crate::analysis::signed(after.p95_ns, before.p95_ns));
    let p99_delta_ns = base
        .zip(head)
        .map(|(before, after)| crate::analysis::signed(after.p99_ns, before.p99_ns));
    let call_count_delta = base
        .zip(head)
        .map(|(before, after)| crate::analysis::signed(after.call_count, before.call_count));
    MarkerDiff {
        domain,
        path,
        base,
        head,
        mean_delta_ns,
        mean_delta_percent,
        p95_delta_ns,
        p99_delta_ns,
        call_count_delta,
    }
}
