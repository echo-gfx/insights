//! Bottom drawer tab: true hierarchical Call Tree isolated by `(domain, path)`
//! with expand/collapse state, virtual scrolling, and monospace metrics.

use insights_i18n::t;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    App, ClickEvent, Context, ElementId, FocusHandle, Focusable, FontWeight, IntoElement, Render,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use insights_model::TrackDomain;
use insights_query::MarkerSummary;

use crate::session::{format_count, format_duration};
use crate::workspace::Workspace;

use super::summary::domain_badge;

type NodeKey = (TrackDomain, Vec<String>);

#[derive(Clone, Debug)]
struct VisibleTreeRow {
    marker: MarkerSummary,
    depth: usize,
    has_children: bool,
    is_collapsed: bool,
    parent_inclusive_ns: u64,
}

#[derive(Default)]
struct TreeBuilder<'a> {
    marker: Option<&'a MarkerSummary>,
    children: BTreeMap<String, TreeBuilder<'a>>,
}

impl<'a> TreeBuilder<'a> {
    fn sort_key(&self) -> u64 {
        self.marker.map_or(0, |m| m.inclusive_time_ns).max(
            self.children
                .values()
                .map(Self::sort_key)
                .max()
                .unwrap_or(0),
        )
    }

    fn flatten(
        &self,
        domain: TrackDomain,
        path: &mut Vec<String>,
        depth: usize,
        parent_inclusive_ns: u64,
        collapsed: &HashSet<NodeKey>,
        out: &mut Vec<VisibleTreeRow>,
    ) {
        let mut entries: Vec<(&String, &TreeBuilder<'a>)> = self.children.iter().collect();
        entries.sort_by(|(name_a, node_a), (name_b, node_b)| {
            node_b
                .sort_key()
                .cmp(&node_a.sort_key())
                .then_with(|| name_a.cmp(name_b))
        });
        for (segment, node) in entries {
            path.push(segment.clone());
            let has_children = !node.children.is_empty();
            let is_collapsed = has_children && collapsed.contains(&(domain, path.clone()));
            let next_parent_incl = node
                .marker
                .map_or(parent_inclusive_ns, |m| m.inclusive_time_ns.max(1));
            if let Some(marker) = node.marker {
                out.push(VisibleTreeRow {
                    marker: marker.clone(),
                    depth,
                    has_children,
                    is_collapsed,
                    parent_inclusive_ns,
                });
                if !is_collapsed {
                    node.flatten(domain, path, depth + 1, next_parent_incl, collapsed, out);
                }
            } else {
                node.flatten(domain, path, depth, parent_inclusive_ns, collapsed, out);
            }
            path.pop();
        }
    }
}

/// Builds and flattens a hierarchical call tree isolated by `(domain, path)`.
fn build_call_tree(markers: &[MarkerSummary], collapsed: &HashSet<NodeKey>) -> Vec<VisibleTreeRow> {
    let mut roots: BTreeMap<TrackDomain, TreeBuilder<'_>> = BTreeMap::new();
    for marker in markers {
        if marker.path.is_empty() {
            continue;
        }
        let mut cursor = roots.entry(marker.domain).or_default();
        for segment in &marker.path {
            cursor = cursor.children.entry(segment.clone()).or_default();
        }
        cursor.marker = Some(marker);
    }
    let mut rows = Vec::with_capacity(markers.len());
    let mut path = Vec::new();
    for (domain, root) in roots {
        let total_root_incl: u64 = root
            .children
            .values()
            .map(TreeBuilder::sort_key)
            .sum::<u64>()
            .max(1);
        root.flatten(domain, &mut path, 0, total_root_incl, collapsed, &mut rows);
    }
    rows
}

pub(crate) struct SessionsPanel {
    workspace: WeakEntity<Workspace>,
    collapsed: HashSet<NodeKey>,
    scroll_handle: UniformListScrollHandle,
    focus: FocusHandle,
}

impl SessionsPanel {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            collapsed: HashSet::new(),
            scroll_handle: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    fn toggle_node(&mut self, key: NodeKey, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&key) {
            self.collapsed.insert(key);
        }
        cx.notify();
    }
}

impl Focusable for SessionsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SessionsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = crate::style::ChromeStyle::panel_theme(cx.theme());
        let Ok((selection, markers, domain_filter, time_unit)) =
            self.workspace.read_with(cx, |ws, _| {
                (
                    ws.selection.clone(),
                    ws.active_markers(),
                    ws.domain_filter,
                    ws.prefs.time_unit,
                )
            })
        else {
            return div().into_any_element();
        };

        let filtered_markers: Vec<MarkerSummary> = markers
            .iter()
            .filter(|m| domain_filter.is_none_or(|d| m.domain == d))
            .cloned()
            .collect();
        let visible_rows = Rc::new(build_call_tree(&filtered_markers, &self.collapsed));
        let row_count = visible_rows.len();
        let workspace = self.workspace.clone();
        let row_theme = theme.clone();
        let this_entity = cx.entity().downgrade();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.table)
            .children(super::analysis_scope(&self.workspace, cx))
            .child(
                div()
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
                    .child(div().flex_1().child(t!("ui.call_tree.call_hierarchy")))
                    .child(div().w(px(72.)).text_right().child(t!("ui.common.calls")))
                    .child(
                        div()
                            .w(px(90.))
                            .text_right()
                            .child(t!("ui.common.self_mean")),
                    )
                    .child(
                        div()
                            .w(px(90.))
                            .text_right()
                            .child(t!("ui.common.incl_mean")),
                    )
                    .child(
                        div()
                            .w(px(136.))
                            .text_right()
                            .child(t!("ui.call_tree.pct_of_parent")),
                    ),
            )
            .child(if row_count == 0 {
                div()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t!("ui.common.no_markers_match_the_current_filter"))
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        uniform_list("calltree-list", row_count, move |range, _, _| {
                            range
                                .map(|idx| {
                                    let row = &visible_rows[idx];
                                    let marker = &row.marker;
                                    let path = marker.path.clone();
                                    let toggle_key = (marker.domain, path.clone());
                                    let leaf = marker
                                        .path
                                        .last()
                                        .cloned()
                                        .unwrap_or_else(|| "—".to_owned());
                                    let domain = marker.domain;
                                    let is_selected = selection
                                        .as_ref()
                                        .is_some_and(|s| s.domain == domain && s.path == path);
                                    let ws = workspace.clone();
                                    let entity = this_entity.clone();
                                    let indent = (row.depth as f32) * 16.0;
                                    let self_mean = marker.self_time_ns as f64
                                        / marker.stats.call_count.max(1) as f64;
                                    let pct = (marker.inclusive_time_ns as f64
                                        / row.parent_inclusive_ns.max(1) as f64
                                        * 100.0)
                                        .clamp(0.0, 100.0);
                                    let bar_ratio = (pct / 100.0) as f32;
                                    let fill_px =
                                        (72.0 * bar_ratio).max(if pct > 0.0 { 2.0 } else { 0.0 });

                                    div()
                                        .id(ElementId::Name(format!("calltree-row-{idx}").into()))
                                        .w_full()
                                        .h(px(26.))
                                        .px_3()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .border_b_1()
                                        .border_color(row_theme.table_row_border)
                                        .text_xs()
                                        .cursor_pointer()
                                        .when(is_selected, |this| this.bg(row_theme.sidebar_accent))
                                        .when(!is_selected, |this| {
                                            this.when(idx % 2 == 1, |el| {
                                                el.bg(row_theme.table_even)
                                            })
                                            .hover(|style| style.bg(row_theme.table_hover))
                                        })
                                        .on_click(move |_, _, cx| {
                                            super::focus_marker(&ws, domain, path.clone(), cx)
                                        })
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .pl(px(indent))
                                                .overflow_hidden()
                                                .child(if row.has_children {
                                                    div()
                                                        .id(ElementId::Name(
                                                            format!("calltree-toggle-{idx}").into(),
                                                        ))
                                                        .size(px(18.))
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(row_theme.radius)
                                                        .hover(|style| style.bg(row_theme.accent))
                                                        .on_click(move |_: &ClickEvent, _, cx| {
                                                            cx.stop_propagation();
                                                            let _ =
                                                                entity.update(cx, |this, cx| {
                                                                    this.toggle_node(
                                                                        toggle_key.clone(),
                                                                        cx,
                                                                    );
                                                                });
                                                        })
                                                        .child(
                                                            Icon::new(if row.is_collapsed {
                                                                IconName::ChevronRight
                                                            } else {
                                                                IconName::ChevronDown
                                                            })
                                                            .size_3()
                                                            .text_color(row_theme.muted_foreground),
                                                        )
                                                        .into_any_element()
                                                } else {
                                                    div()
                                                        .w(px(18.))
                                                        .flex_shrink_0()
                                                        .into_any_element()
                                                })
                                                .when(row.depth == 0, |this| {
                                                    this.child(domain_badge(
                                                        &row_theme,
                                                        marker.domain,
                                                    ))
                                                })
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .font_weight(if row.depth == 0 {
                                                            FontWeight::SEMIBOLD
                                                        } else {
                                                            FontWeight::MEDIUM
                                                        })
                                                        .text_color(if is_selected {
                                                            row_theme.sidebar_accent_foreground
                                                        } else {
                                                            row_theme.foreground
                                                        })
                                                        .text_ellipsis()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .child(leaf),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .w(px(72.))
                                                .flex_shrink_0()
                                                .font_family(row_theme.mono_font_family.clone())
                                                .text_right()
                                                .text_color(row_theme.muted_foreground)
                                                .child(format_count(marker.stats.call_count)),
                                        )
                                        .child(
                                            div()
                                                .w(px(90.))
                                                .flex_shrink_0()
                                                .font_family(row_theme.mono_font_family.clone())
                                                .text_right()
                                                .text_color(row_theme.muted_foreground)
                                                .child(format_duration(self_mean, time_unit)),
                                        )
                                        .child(
                                            div()
                                                .w(px(90.))
                                                .flex_shrink_0()
                                                .font_family(row_theme.mono_font_family.clone())
                                                .text_right()
                                                .text_color(row_theme.foreground)
                                                .child(format_duration(
                                                    marker.stats.mean_ns,
                                                    time_unit,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .w(px(136.))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_end()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .w(px(72.))
                                                        .h(px(6.))
                                                        .rounded(row_theme.radius)
                                                        .bg(row_theme.muted)
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .w(px(fill_px))
                                                                .h_full()
                                                                .bg(row_theme.cyan),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(50.))
                                                        .font_family(
                                                            row_theme.mono_font_family.clone(),
                                                        )
                                                        .text_right()
                                                        .text_color(row_theme.muted_foreground)
                                                        .child(format!("{pct:.1}%")),
                                                ),
                                        )
                                })
                                .collect()
                        })
                        .size_full()
                        .track_scroll(&self.scroll_handle),
                    )
                    .into_any_element()
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_query::MarkerStatistics;

    fn mk_marker(domain: TrackDomain, path: &[&str], incl_ns: u64) -> MarkerSummary {
        MarkerSummary {
            domain,
            path: path.iter().map(|s| (*s).to_owned()).collect(),
            self_time_ns: incl_ns / 2,
            inclusive_time_ns: incl_ns,
            stats: MarkerStatistics {
                mean_ns: incl_ns as f64,
                min_ns: incl_ns,
                max_ns: incl_ns,
                p50_ns: incl_ns,
                p95_ns: incl_ns,
                p99_ns: incl_ns,
                call_count: 1,
            },
        }
    }

    #[test]
    fn call_tree_orders_siblings_and_respects_collapse() {
        let markers = vec![
            mk_marker(TrackDomain::Gpu, &["Frame", "Shadow"], 300),
            mk_marker(TrackDomain::Gpu, &["Frame", "GBuffer"], 700),
            mk_marker(TrackDomain::Gpu, &["Frame", "GBuffer", "Opaque"], 500),
            mk_marker(TrackDomain::Gpu, &["Frame"], 1000),
        ];

        let expanded = build_call_tree(&markers, &HashSet::new());
        let paths: Vec<Vec<String>> = expanded.iter().map(|r| r.marker.path.clone()).collect();
        assert_eq!(
            paths,
            vec![
                vec!["Frame"],
                vec!["Frame", "GBuffer"],
                vec!["Frame", "GBuffer", "Opaque"],
                vec!["Frame", "Shadow"],
            ]
        );
        assert_eq!(expanded[0].depth, 0);
        assert!(expanded[0].has_children);
        assert_eq!(expanded[1].depth, 1);
        assert_eq!(expanded[2].depth, 2);

        let mut collapsed = HashSet::new();
        collapsed.insert((
            TrackDomain::Gpu,
            vec!["Frame".to_owned(), "GBuffer".to_owned()],
        ));
        let after = build_call_tree(&markers, &collapsed);
        let paths_after: Vec<Vec<String>> = after.iter().map(|r| r.marker.path.clone()).collect();
        assert_eq!(
            paths_after,
            vec![
                vec!["Frame"],
                vec!["Frame", "GBuffer"],
                vec!["Frame", "Shadow"],
            ]
        );
    }

    #[test]
    fn call_tree_keeps_cpu_and_gpu_same_names_isolated() {
        let markers = vec![
            mk_marker(TrackDomain::Cpu, &["Frame"], 800),
            mk_marker(TrackDomain::Gpu, &["Frame"], 1200),
        ];
        let rows = build_call_tree(&markers, &HashSet::new());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].marker.domain, TrackDomain::Cpu);
        assert_eq!(rows[1].marker.domain, TrackDomain::Gpu);
    }
}
