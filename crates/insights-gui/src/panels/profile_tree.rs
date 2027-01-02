//! Shared virtualized tree chrome, metric cells, and O(1) `subtree_end` skipping
//! helpers reused by the Call Tree (`sessions.rs`) and Bottom-Up (`bottom_up.rs`) panels.

use std::collections::HashSet;

use gpui_kit::component::theme::Theme;
use gpui_kit::{AnyElement, FontWeight, Pixels, div, prelude::*, px};
use insights_i18n::t;
use insights_model::TrackDomain;
use insights_query::{CallGraph, CallNodeId};

/// Computes visible preorder node indices from a [`CallGraph`], skipping collapsed
/// subtrees in O(1) using `CallNode::subtree_end`.
#[allow(dead_code)]
pub(super) fn visible_call_graph_nodes(
    graph: &CallGraph,
    collapsed: &HashSet<CallNodeId>,
    domain_filter: Option<TrackDomain>,
) -> Vec<(CallNodeId, bool)> {
    let mut visible = Vec::with_capacity(graph.nodes.len());
    let mut idx = 0usize;
    while idx < graph.nodes.len() {
        let node = &graph.nodes[idx];
        if domain_filter.is_some_and(|d| d != node.domain) {
            idx = node.subtree_end as usize;
            continue;
        }
        let id = idx as CallNodeId;
        let is_collapsed = node.has_children && !collapsed.is_empty() && collapsed.contains(&id);
        visible.push((id, is_collapsed));
        if is_collapsed {
            idx = node.subtree_end as usize;
        } else {
            idx += 1;
        }
    }
    visible
}

/// Shared 26 px table header bar used by Call Tree and Bottom-Up panels.
pub(super) fn profile_table_header(
    theme: &Theme,
    title: &'static str,
    columns: &[(&'static str, Pixels)],
) -> AnyElement {
    let mut row = div()
        .h(px(26.))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .gap_3()
        .bg(theme.table_head)
        .border_b_1()
        .border_color(theme.border)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.table_head_foreground)
        .child(div().flex_1().child(title));
    for &(label, width) in columns {
        row = row.child(div().w(width).text_right().child(label));
    }
    row.into_any_element()
}

/// Shared empty-state placeholder for filtered profile tables.
pub(super) fn profile_empty_state(theme: &Theme) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .p_4()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(t!("ui.common.no_markers_match_the_current_filter"))
        .into_any_element()
}

/// Shared right-aligned monospace metric cell.
#[allow(dead_code)]
pub(super) fn metric_cell(width: Pixels, text: String, color: gpui_kit::Hsla) -> AnyElement {
    div()
        .w(width)
        .flex_shrink_0()
        .text_right()
        .font_family("monospace")
        .text_xs()
        .text_color(color)
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{RawSlice, StringPool, TraceSession, Track, TrackKind};

    #[test]
    fn visible_call_graph_nodes_skips_collapsed_subtree_in_o1() {
        let mut strings = StringPool::default();
        let tn = strings.intern("Main");
        let cat = strings.intern("cpu");
        let root = strings.intern("Root");
        let child = strings.intern("Child");
        let leaf = strings.intern("Leaf");
        let sib = strings.intern("Sibling");
        let track = Track::from_raw_slices(
            0,
            tn,
            TrackKind::Thread { tid: 1 },
            None,
            vec![
                RawSlice {
                    start_ns: 0,
                    dur_ns: 100,
                    depth: 0,
                    name_id: root,
                    category_id: cat,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 10,
                    dur_ns: 50,
                    depth: 1,
                    name_id: child,
                    category_id: cat,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 20,
                    dur_ns: 20,
                    depth: 2,
                    name_id: leaf,
                    category_id: cat,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 120,
                    dur_ns: 30,
                    depth: 0,
                    name_id: sib,
                    category_id: cat,
                    correlation_key: None,
                },
            ],
        );
        let session = TraceSession {
            strings,
            tracks: vec![track],
            end_ns: 150,
            ..TraceSession::empty()
        };
        let graph = CallGraph::build(&session, None, None);
        assert_eq!(graph.nodes.len(), 4);

        let all = visible_call_graph_nodes(&graph, &HashSet::new(), None);
        assert_eq!(all.len(), 4);

        let mut collapsed = HashSet::new();
        collapsed.insert(0);
        let skipped = visible_call_graph_nodes(&graph, &collapsed, None);
        assert_eq!(skipped, vec![(0, true), (3, false)]);
    }
}
