use insights_model::TrackDomain;
use rustc_hash::FxHashMap;
use serde::Serialize;

use crate::markers::MarkerSummary;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BottomUpCaller {
    pub caller_path: Vec<String>,
    pub full_path: Vec<String>,
    pub self_time_ns: u64,
    pub inclusive_time_ns: u64,
    pub call_count: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BottomUpEntry {
    pub domain: TrackDomain,
    pub name: String,
    pub self_time_ns: u64,
    pub inclusive_time_ns: u64,
    pub call_count: u64,
    pub mean_self_ns: f64,
    pub callers: Vec<BottomUpCaller>,
}

/// Aggregates flat marker summaries into a Bottom-Up self-time table with inverted caller paths.
pub fn summarize_bottom_up(markers: &[MarkerSummary]) -> Vec<BottomUpEntry> {
    let mut grouped: FxHashMap<(TrackDomain, &str), BottomUpEntry> =
        FxHashMap::with_capacity_and_hasher(markers.len(), Default::default());

    for marker in markers {
        let Some(leaf_name) = marker.path.last().map(String::as_str) else {
            continue;
        };
        let entry = grouped
            .entry((marker.domain, leaf_name))
            .or_insert_with(|| BottomUpEntry {
                domain: marker.domain,
                name: leaf_name.to_owned(),
                self_time_ns: 0,
                inclusive_time_ns: 0,
                call_count: 0,
                mean_self_ns: 0.0,
                callers: Vec::new(),
            });
        let caller_path = if marker.path.len() > 1 {
            marker.path[..marker.path.len() - 1].to_vec()
        } else {
            Vec::new()
        };
        entry.self_time_ns = entry.self_time_ns.saturating_add(marker.self_time_ns);
        // Avoid double-counting inclusive time when a function calls itself recursively.
        if !caller_path.iter().any(|ancestor| ancestor == leaf_name) {
            entry.inclusive_time_ns = entry
                .inclusive_time_ns
                .saturating_add(marker.inclusive_time_ns);
        }
        entry.call_count = entry.call_count.saturating_add(marker.stats.call_count);

        entry.callers.push(BottomUpCaller {
            caller_path,
            full_path: marker.path.clone(),
            self_time_ns: marker.self_time_ns,
            inclusive_time_ns: marker.inclusive_time_ns,
            call_count: marker.stats.call_count,
        });
    }

    let mut entries: Vec<BottomUpEntry> = grouped
        .into_values()
        .map(|mut entry| {
            entry.mean_self_ns = if entry.call_count > 0 {
                entry.self_time_ns as f64 / entry.call_count as f64
            } else {
                0.0
            };
            entry.callers.sort_unstable_by(|a, b| {
                b.self_time_ns
                    .cmp(&a.self_time_ns)
                    .then_with(|| b.inclusive_time_ns.cmp(&a.inclusive_time_ns))
                    .then_with(|| a.full_path.cmp(&b.full_path))
            });
            entry
        })
        .collect();

    entries.sort_unstable_by(|a, b| {
        b.self_time_ns
            .cmp(&a.self_time_ns)
            .then_with(|| b.inclusive_time_ns.cmp(&a.inclusive_time_ns))
            .then_with(|| a.domain.cmp(&b.domain))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries
}
