use insights_model::{StringId, TraceSession, TrackDomain};
use rustc_hash::FxHashMap;
use serde::Serialize;

use crate::call_graph::{CallGraph, CallNodeId};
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

#[derive(Clone, Copy, Debug)]
struct BottomUpGroup {
    domain: TrackDomain,
    name_id: StringId,
    start: u32,
    len: u32,
}

/// Compact flat CSR index mapping `(TrackDomain, StringId)` to call-graph nodes.
#[derive(Clone, Debug, Default)]
pub struct BottomUpIndex {
    groups: Vec<BottomUpGroup>,
    node_ids: Vec<CallNodeId>,
}

impl BottomUpIndex {
    pub fn build(graph: &CallGraph) -> Self {
        let count = graph.nodes.len();
        if count == 0 {
            return Self::default();
        }
        let mut map: FxHashMap<(TrackDomain, StringId), u32> =
            FxHashMap::with_capacity_and_hasher(count, Default::default());
        let mut groups: Vec<BottomUpGroup> = Vec::with_capacity(count);
        let mut node_group = Vec::with_capacity(count);

        for node in &graph.nodes {
            let group_idx = if let Some(&idx) = map.get(&(node.domain, node.name_id)) {
                groups[idx as usize].len += 1;
                idx
            } else {
                let idx = groups.len() as u32;
                groups.push(BottomUpGroup {
                    domain: node.domain,
                    name_id: node.name_id,
                    start: 0,
                    len: 1,
                });
                map.insert((node.domain, node.name_id), idx);
                idx
            };
            node_group.push(group_idx);
        }

        let mut offset = 0_u32;
        for group in &mut groups {
            group.start = offset;
            offset += group.len;
            group.len = 0;
        }

        let mut node_ids = vec![0_u32; count];
        for (nid, group_idx) in node_group.into_iter().enumerate() {
            let group = &mut groups[group_idx as usize];
            node_ids[(group.start + group.len) as usize] = nid as CallNodeId;
            group.len += 1;
        }

        Self { groups, node_ids }
    }

    pub fn materialize(&self, graph: &CallGraph, session: &TraceSession) -> Vec<BottomUpEntry> {
        let names: Vec<&str> = graph
            .nodes
            .iter()
            .map(|node| session.strings.get(node.name_id).unwrap_or("Unknown"))
            .collect();
        let mut entries = Vec::with_capacity(self.groups.len());
        let mut ancestors: Vec<CallNodeId> = Vec::new();

        for group in &self.groups {
            let name_id = group.name_id;
            let name_str = session.strings.get(name_id).unwrap_or("Unknown");
            let name = name_str.to_owned();
            let start = group.start as usize;
            let end = start + group.len as usize;
            let slice = &self.node_ids[start..end];

            let mut self_time_ns = 0_u64;
            let mut inclusive_time_ns = 0_u64;
            let mut call_count = 0_u64;
            let mut callers = Vec::with_capacity(slice.len());

            for &nid in slice {
                let node = &graph.nodes[nid as usize];
                self_time_ns = self_time_ns.saturating_add(node.self_time_ns);
                call_count = call_count.saturating_add(node.call_count);

                ancestors.clear();
                let mut recursive = false;
                let mut cursor = node.parent;
                while let Some(pid) = cursor {
                    let parent = &graph.nodes[pid as usize];
                    if parent.name_id == name_id {
                        recursive = true;
                    }
                    ancestors.push(pid);
                    cursor = parent.parent;
                }
                ancestors.reverse();

                if !recursive {
                    inclusive_time_ns = inclusive_time_ns.saturating_add(node.inclusive_time_ns);
                }

                let mut caller_path = Vec::with_capacity(ancestors.len());
                let mut full_path = Vec::with_capacity(ancestors.len() + 1);
                for &pid in &ancestors {
                    let label = names[pid as usize];
                    caller_path.push(label.to_owned());
                    full_path.push(label.to_owned());
                }
                full_path.push(name.clone());

                callers.push(BottomUpCaller {
                    caller_path,
                    full_path,
                    self_time_ns: node.self_time_ns,
                    inclusive_time_ns: node.inclusive_time_ns,
                    call_count: node.call_count,
                });
            }

            let mean_self_ns = if call_count > 0 {
                self_time_ns as f64 / call_count as f64
            } else {
                0.0
            };
            callers.sort_unstable_by(|a, b| {
                b.self_time_ns
                    .cmp(&a.self_time_ns)
                    .then_with(|| b.inclusive_time_ns.cmp(&a.inclusive_time_ns))
                    .then_with(|| a.full_path.cmp(&b.full_path))
            });
            entries.push(BottomUpEntry {
                domain: group.domain,
                name,
                self_time_ns,
                inclusive_time_ns,
                call_count,
                mean_self_ns,
                callers,
            });
        }
        entries.sort_unstable_by(|a, b| {
            b.self_time_ns
                .cmp(&a.self_time_ns)
                .then_with(|| b.inclusive_time_ns.cmp(&a.inclusive_time_ns))
                .then_with(|| a.domain.cmp(&b.domain))
                .then_with(|| a.name.cmp(&b.name))
        });
        entries
    }
}

/// Aggregates a [`CallGraph`] directly into a Bottom-Up self-time table using integer keys.
pub fn summarize_bottom_up_from_graph(
    graph: &CallGraph,
    session: &TraceSession,
) -> Vec<BottomUpEntry> {
    BottomUpIndex::build(graph).materialize(graph, session)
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
