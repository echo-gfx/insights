use std::collections::BTreeMap;

use insights_model::TrackDomain;

use crate::MarkerSummary;
use crate::call_graph::CallGraph;

#[derive(Clone, Debug, PartialEq)]
pub struct CallTreeRow {
    pub marker_index: usize,
    pub depth: usize,
    pub has_children: bool,
    pub parent_inclusive_ns: u64,
}

#[derive(Default)]
struct TreeNode {
    marker: Option<usize>,
    children: BTreeMap<String, TreeNode>,
}

impl TreeNode {
    fn sort_key(&self, markers: &[MarkerSummary]) -> u64 {
        self.marker.map_or_else(
            || {
                self.children
                    .values()
                    .map(|child| child.sort_key(markers))
                    .fold(0, u64::saturating_add)
            },
            |index| markers[index].inclusive_time_ns,
        )
    }

    fn flatten(
        &self,
        path: &mut Vec<String>,
        depth: usize,
        parent_inclusive_ns: u64,
        markers: &[MarkerSummary],
        rows: &mut Vec<CallTreeRow>,
    ) {
        let mut children = self.children.iter().collect::<Vec<_>>();
        children.sort_unstable_by(|(name_a, node_a), (name_b, node_b)| {
            node_b
                .sort_key(markers)
                .cmp(&node_a.sort_key(markers))
                .then_with(|| name_a.cmp(name_b))
        });
        for (name, node) in children {
            path.push(name.clone());
            let has_children = !node.children.is_empty();
            let next_parent_inclusive_ns = node.marker.map_or(parent_inclusive_ns, |index| {
                markers[index].inclusive_time_ns.max(1)
            });
            if let Some(marker_index) = node.marker {
                rows.push(CallTreeRow {
                    marker_index,
                    depth,
                    has_children,
                    parent_inclusive_ns,
                });
                node.flatten(path, depth + 1, next_parent_inclusive_ns, markers, rows);
            } else {
                node.flatten(path, depth, parent_inclusive_ns, markers, rows);
            }
            path.pop();
        }
    }
}

/// Derives parent-before-child call-tree rows directly from a preorder [`CallGraph`].
///
/// `marker_index_for_node` maps each `CallNodeId` to its position in the caller's
/// `MarkerSummary` slice.
pub fn summarize_call_tree_from_graph(
    graph: &CallGraph,
    marker_index_for_node: &[usize],
) -> Vec<CallTreeRow> {
    let mut domain_totals = [0_u64; 3];
    let domain_slot = |d: TrackDomain| match d {
        TrackDomain::Cpu => 0,
        TrackDomain::Gpu => 1,
        TrackDomain::Other => 2,
    };
    for &root_id in &graph.roots {
        let node = &graph.nodes[root_id as usize];
        let slot = domain_slot(node.domain);
        domain_totals[slot] = domain_totals[slot].saturating_add(node.inclusive_time_ns);
    }

    let mut rows = Vec::with_capacity(graph.nodes.len());
    for (idx, node) in graph.nodes.iter().enumerate() {
        let parent_inclusive_ns = match node.parent {
            Some(pid) => graph.nodes[pid as usize].inclusive_time_ns.max(1),
            None => domain_totals[domain_slot(node.domain)].max(1),
        };
        let marker_index = marker_index_for_node.get(idx).copied().unwrap_or(idx);
        rows.push(CallTreeRow {
            marker_index,
            depth: usize::from(node.depth),
            has_children: node.has_children,
            parent_inclusive_ns,
        });
    }
    rows
}

/// Builds parent-before-child call-tree rows ordered by inclusive weight.
pub fn summarize_call_tree(markers: &[MarkerSummary]) -> Vec<CallTreeRow> {
    let mut roots = BTreeMap::<TrackDomain, TreeNode>::new();
    for (marker_index, marker) in markers.iter().enumerate() {
        if marker.path.is_empty() {
            continue;
        }
        let mut cursor = roots.entry(marker.domain).or_default();
        for segment in &marker.path {
            cursor = cursor.children.entry(segment.clone()).or_default();
        }
        cursor.marker = Some(marker_index);
    }

    let mut rows = Vec::with_capacity(markers.len());
    let mut path = Vec::new();
    for root in roots.into_values() {
        let total_root_inclusive_ns = root
            .children
            .values()
            .map(|child| child.sort_key(markers))
            .fold(0, u64::saturating_add)
            .max(1);
        root.flatten(&mut path, 0, total_root_inclusive_ns, markers, &mut rows);
    }
    rows
}

#[cfg(test)]
mod tests {
    use insights_model::TrackDomain;

    use crate::{MarkerStatistics, MarkerSummary};

    use super::summarize_call_tree;

    fn marker(path: &[&str], inclusive_time_ns: u64) -> MarkerSummary {
        MarkerSummary {
            domain: TrackDomain::Cpu,
            path: path.iter().map(|name| (*name).to_owned()).collect(),
            self_time_ns: inclusive_time_ns / 2,
            inclusive_time_ns,
            stats: MarkerStatistics {
                mean_ns: inclusive_time_ns as f64,
                min_ns: inclusive_time_ns,
                max_ns: inclusive_time_ns,
                p50_ns: inclusive_time_ns,
                p95_ns: inclusive_time_ns,
                p99_ns: inclusive_time_ns,
                call_count: 1,
            },
        }
    }

    #[test]
    fn call_tree_sorts_siblings_and_keeps_markerless_ancestors() {
        let markers = vec![
            marker(&["Root", "Small"], 300),
            marker(&["Root", "Large"], 700),
            marker(&["Root", "Large", "Leaf"], 500),
        ];
        let rows = summarize_call_tree(&markers);
        let paths = rows
            .iter()
            .map(|row| markers[row.marker_index].path.join("/"))
            .collect::<Vec<_>>();
        assert_eq!(paths, ["Root/Large", "Root/Large/Leaf", "Root/Small"]);
        assert_eq!(rows[0].depth, 0);
        assert_eq!(rows[0].parent_inclusive_ns, 1_000);
        assert_eq!(rows[1].parent_inclusive_ns, 700);
    }
}
