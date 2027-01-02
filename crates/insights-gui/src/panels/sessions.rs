//! Bottom drawer tab: true hierarchical Call Tree isolated by `(domain, path)`
//! with expand/collapse state, virtual scrolling, and monospace metrics.

use insights_i18n::t;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, ElementId, FocusHandle, Focusable, FontWeight,
    IntoElement, Render, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px,
    uniform_list,
};
use insights_model::{SampleKind, TrackDomain};
use insights_query::{CallTreeRow, SampleProfile};

use crate::session::{format_count, format_duration};
use crate::workspace::{AnalysisQuery, Workspace};

use super::profile_tree::{profile_empty_state, profile_table_header};
use super::summary::domain_badge;
use super::{AnalysisMode, analysis_source_switch};

type NodeKey = (TrackDomain, Vec<String>);
type SampleNodeKey = (SampleKind, String, Vec<String>);
type VisibleRows = Rc<Vec<(usize, bool)>>;

struct TimedRowsCache {
    analysis: std::sync::Arc<insights_query::SessionAnalysis>,
    collapse_generation: u64,
    domain_filter: Option<TrackDomain>,
    rows: VisibleRows,
}

struct SampleRowsCache {
    profile: std::sync::Arc<SampleProfile>,
    collapse_generation: u64,
    rows: VisibleRows,
}

fn visible_sample_call_tree(
    profile: &SampleProfile,
    collapsed: &HashSet<SampleNodeKey>,
) -> Vec<(usize, bool)> {
    if collapsed.is_empty() {
        return (0..profile.call_tree.len())
            .map(|index| (index, false))
            .collect();
    }

    let mut rows = Vec::new();
    let mut collapsed_ancestors = Vec::<(SampleKind, &str, usize)>::new();
    for (index, frame) in profile.call_tree.iter().enumerate() {
        while collapsed_ancestors
            .last()
            .is_some_and(|(_, _, depth)| *depth >= frame.depth)
        {
            collapsed_ancestors.pop();
        }
        if collapsed_ancestors
            .last()
            .is_some_and(|(kind, thread, _)| *kind == frame.kind && *thread == frame.thread)
        {
            continue;
        }
        let is_collapsed = frame.has_children
            && collapsed.contains(&(frame.kind, frame.thread.clone(), frame.path.clone()));
        rows.push((index, is_collapsed));
        if is_collapsed {
            collapsed_ancestors.push((frame.kind, frame.thread.as_str(), frame.depth));
        }
    }
    rows
}

fn visible_call_tree(
    tree: &[CallTreeRow],
    markers: &[insights_query::MarkerSummary],
    collapsed: &HashSet<NodeKey>,
    domain_filter: Option<TrackDomain>,
) -> Vec<(usize, bool)> {
    let mut rows = Vec::new();
    let mut collapsed_ancestors = Vec::<(TrackDomain, usize)>::new();
    for (index, row) in tree.iter().enumerate() {
        let marker = &markers[row.marker_index];
        if domain_filter.is_some_and(|domain| domain != marker.domain) {
            continue;
        }
        while collapsed_ancestors
            .last()
            .is_some_and(|(_, depth)| *depth >= row.depth)
        {
            collapsed_ancestors.pop();
        }
        if collapsed_ancestors
            .last()
            .is_some_and(|(domain, _)| *domain == marker.domain)
        {
            continue;
        }
        let is_collapsed = row.has_children
            && !collapsed.is_empty()
            && collapsed.contains(&(marker.domain, marker.path.clone()));
        rows.push((index, is_collapsed));
        if is_collapsed {
            collapsed_ancestors.push((marker.domain, row.depth));
        }
    }
    rows
}

pub(crate) struct SessionsPanel {
    workspace: WeakEntity<Workspace>,
    collapsed: HashSet<NodeKey>,
    sample_collapsed: HashSet<SampleNodeKey>,
    collapse_generation: u64,
    timed_rows: Option<TimedRowsCache>,
    sample_rows: Option<SampleRowsCache>,
    scroll_handle: UniformListScrollHandle,
    focus: FocusHandle,
}

impl SessionsPanel {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            collapsed: HashSet::new(),
            sample_collapsed: HashSet::new(),
            collapse_generation: 0,
            timed_rows: None,
            sample_rows: None,
            scroll_handle: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    fn toggle_node(&mut self, key: NodeKey, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&key) {
            self.collapsed.insert(key);
        }
        self.collapse_generation = self.collapse_generation.wrapping_add(1);
        cx.notify();
    }

    fn toggle_sample_node(&mut self, key: SampleNodeKey, cx: &mut Context<Self>) {
        if !self.sample_collapsed.remove(&key) {
            self.sample_collapsed.insert(key);
        }
        self.collapse_generation = self.collapse_generation.wrapping_add(1);
        cx.notify();
    }

    fn visible_timed_rows(
        &mut self,
        analysis: &std::sync::Arc<insights_query::SessionAnalysis>,
        tree: &[CallTreeRow],
        markers: &[insights_query::MarkerSummary],
        domain_filter: Option<TrackDomain>,
    ) -> Option<VisibleRows> {
        if self.collapsed.is_empty() && domain_filter.is_none() {
            self.timed_rows = None;
            return None;
        }
        if let Some(cache) = &self.timed_rows
            && std::sync::Arc::ptr_eq(&cache.analysis, analysis)
            && cache.collapse_generation == self.collapse_generation
            && cache.domain_filter == domain_filter
        {
            return Some(cache.rows.clone());
        }
        let rows = Rc::new(visible_call_tree(
            tree,
            markers,
            &self.collapsed,
            domain_filter,
        ));
        self.timed_rows = Some(TimedRowsCache {
            analysis: analysis.clone(),
            collapse_generation: self.collapse_generation,
            domain_filter,
            rows: rows.clone(),
        });
        Some(rows)
    }

    fn visible_sample_rows(
        &mut self,
        profile: &std::sync::Arc<SampleProfile>,
    ) -> Option<VisibleRows> {
        if self.sample_collapsed.is_empty() {
            self.sample_rows = None;
            return None;
        }
        if let Some(cache) = &self.sample_rows
            && std::sync::Arc::ptr_eq(&cache.profile, profile)
            && cache.collapse_generation == self.collapse_generation
        {
            return Some(cache.rows.clone());
        }
        let rows = Rc::new(visible_sample_call_tree(profile, &self.sample_collapsed));
        self.sample_rows = Some(SampleRowsCache {
            profile: profile.clone(),
            collapse_generation: self.collapse_generation,
            rows: rows.clone(),
        });
        Some(rows)
    }
}

impl Focusable for SessionsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SessionsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let Ok((selection, analysis, domain_filter, time_unit, analysis_mode)) =
            self.workspace.read_with(cx, |ws, _| {
                (
                    ws.selection.clone(),
                    ws.active_analysis(),
                    ws.domain_filter,
                    ws.prefs.time_unit,
                    ws.analysis_mode,
                )
            })
        else {
            return div().into_any_element();
        };

        let source_switch = analysis_source_switch(
            analysis_mode,
            analysis.has_samples(),
            domain_filter,
            {
                let workspace = self.workspace.clone();
                cx.listener(move |_, _, _, cx| {
                    let _ = workspace.update(cx, |ws, cx| {
                        ws.set_analysis_mode(AnalysisMode::Timed, cx);
                    });
                })
            },
            {
                let workspace = self.workspace.clone();
                cx.listener(move |_, _, _, cx| {
                    let _ = workspace.update(cx, |ws, cx| {
                        ws.set_analysis_mode(AnalysisMode::Samples, cx);
                    });
                })
            },
        );
        if source_switch.samples_selected {
            let Some(profile) = analysis.cached_sample_profile() else {
                let _ = self.workspace.update(cx, |ws, cx| {
                    ws.prepare_analysis_view(analysis.clone(), AnalysisQuery::SampleProfile, cx);
                });
                return super::analysis_pending(&self.workspace, source_switch.element, cx);
            };
            let visible_rows = self.visible_sample_rows(&profile);
            return render_sample_call_tree(
                profile,
                visible_rows,
                &self.workspace,
                cx.entity().downgrade(),
                &self.scroll_handle,
                source_switch
                    .element
                    .expect("sample mode has a source switch"),
                cx,
            );
        }

        let markers = analysis.markers();
        let Some(call_tree) = analysis.cached_call_tree() else {
            let _ = self.workspace.update(cx, |ws, cx| {
                ws.prepare_analysis_view(analysis.clone(), AnalysisQuery::CallTree, cx);
            });
            return super::analysis_pending(&self.workspace, None, cx);
        };
        let visible_rows = self.visible_timed_rows(&analysis, &call_tree, &markers, domain_filter);
        let row_count = visible_rows
            .as_ref()
            .map_or(call_tree.len(), |rows| rows.len());
        let tree_rows = call_tree;
        let tree_markers = markers;
        let workspace = self.workspace.clone();
        let row_theme = theme.clone();
        let this_entity = cx.entity().downgrade();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.table)
            .children(super::analysis_scope(&self.workspace, cx))
            .when_some(source_switch.element, |this, switch| this.child(switch))
            .child(profile_table_header(
                theme,
                t!("ui.call_tree.call_hierarchy"),
                &[
                    (t!("ui.common.calls"), px(72.)),
                    (t!("ui.common.self_mean"), px(90.)),
                    (t!("ui.common.incl_mean"), px(90.)),
                    (t!("ui.call_tree.pct_of_parent"), px(136.)),
                ],
            ))
            .child(if row_count == 0 {
                profile_empty_state(theme)
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        uniform_list("calltree-list", row_count, move |range, _, _| {
                            range
                                .map(|idx| {
                                    let (row_index, is_collapsed) = visible_rows
                                        .as_ref()
                                        .map_or((idx, false), |rows| rows[idx]);
                                    let row = &tree_rows[row_index];
                                    let marker = &tree_markers[row.marker_index];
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
                                                            Icon::new(if is_collapsed {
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

fn render_sample_call_tree(
    profile: std::sync::Arc<SampleProfile>,
    visible_rows: Option<VisibleRows>,
    workspace: &WeakEntity<Workspace>,
    this_entity: WeakEntity<SessionsPanel>,
    scroll_handle: &UniformListScrollHandle,
    source_switch: gpui_kit::AnyElement,
    cx: &mut Context<SessionsPanel>,
) -> AnyElement {
    let theme = cx.theme();
    let row_count = visible_rows
        .as_ref()
        .map_or(profile.call_tree.len(), |rows| rows.len());
    let workspace = workspace.clone();
    let row_theme = theme.clone();
    let profile_rows = profile.clone();

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.table)
        .children(super::analysis_scope(&workspace, cx))
        .child(source_switch)
        .child(
            div()
                .h(px(28.))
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
                .child(div().w(px(138.)).text_right().child(t!("ui.common.track")))
                .child(
                    div()
                        .w(px(72.))
                        .text_right()
                        .child(t!("ui.sampling.self_samples")),
                )
                .child(
                    div()
                        .w(px(72.))
                        .text_right()
                        .child(t!("ui.sampling.total_samples")),
                )
                .child(
                    div()
                        .w(px(100.))
                        .text_right()
                        .child(t!("ui.sampling.sample_share")),
                ),
        )
        .child(if row_count == 0 {
            div()
                .flex_1()
                .min_h_0()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t!("ui.sampling.no_samples_match_filter"))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list("sample-calltree-list", row_count, move |range, _, _| {
                        range
                            .map(|index| {
                                let (row_index, is_collapsed) = visible_rows
                                    .as_ref()
                                    .map_or((index, false), |rows| rows[index]);
                                let row = &profile_rows.call_tree[row_index];
                                let key = (row.kind, row.thread.clone(), row.path.clone());
                                let name = row.path.last().cloned().unwrap_or_default();
                                let kind_label = match row.kind {
                                    SampleKind::Cpu => t!("ui.sampling.cpu"),
                                    SampleKind::Allocation => t!("ui.sampling.allocation"),
                                };
                                let denominator = match row.kind {
                                    SampleKind::Cpu => profile_rows.cpu_samples,
                                    SampleKind::Allocation => profile_rows.allocation_samples,
                                }
                                .max(1);
                                let share = row.total_samples as f64 / denominator as f64 * 100.0;
                                let indent = row.depth as f32 * 16.0;
                                let ws = workspace.clone();
                                let entity = this_entity.clone();
                                let thread = row.thread.clone();
                                let latest_ns = row.latest_ns;

                                div()
                                    .id(ElementId::Name(
                                        format!("sample-calltree-row-{index}").into(),
                                    ))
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
                                    .when(index % 2 == 1, |el| el.bg(row_theme.table_even))
                                    .hover(|style| style.bg(row_theme.table_hover))
                                    .on_click(move |_, _, cx| {
                                        super::focus_sample_timestamp(&ws, latest_ns, cx)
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
                                                        format!("sample-calltree-toggle-{index}")
                                                            .into(),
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
                                                        let _ = entity.update(cx, |this, cx| {
                                                            this.toggle_sample_node(
                                                                key.clone(),
                                                                cx,
                                                            );
                                                        });
                                                    })
                                                    .child(
                                                        Icon::new(if is_collapsed {
                                                            IconName::ChevronRight
                                                        } else {
                                                            IconName::ChevronDown
                                                        })
                                                        .size_3()
                                                        .text_color(row_theme.muted_foreground),
                                                    )
                                                    .into_any_element()
                                            } else {
                                                div().w(px(18.)).flex_shrink_0().into_any_element()
                                            })
                                            .when(row.depth == 0, |this| {
                                                this.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_size(px(9.))
                                                        .text_color(row_theme.cyan)
                                                        .child(kind_label),
                                                )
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
                                                    .text_color(row_theme.foreground)
                                                    .text_ellipsis()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .child(name),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(138.))
                                            .flex_shrink_0()
                                            .text_ellipsis()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_right()
                                            .text_color(row_theme.muted_foreground)
                                            .child(thread),
                                    )
                                    .child(
                                        div()
                                            .w(px(72.))
                                            .flex_shrink_0()
                                            .font_family(row_theme.mono_font_family.clone())
                                            .text_right()
                                            .text_color(row_theme.foreground)
                                            .child(format_count(row.self_samples)),
                                    )
                                    .child(
                                        div()
                                            .w(px(72.))
                                            .flex_shrink_0()
                                            .font_family(row_theme.mono_font_family.clone())
                                            .text_right()
                                            .text_color(row_theme.muted_foreground)
                                            .child(format_count(row.total_samples)),
                                    )
                                    .child(
                                        div()
                                            .w(px(100.))
                                            .flex_shrink_0()
                                            .font_family(row_theme.mono_font_family.clone())
                                            .text_right()
                                            .text_color(row_theme.muted_foreground)
                                            .child(format!("{share:.1}%")),
                                    )
                                    .into_any_element()
                            })
                            .collect()
                    })
                    .size_full()
                    .track_scroll(scroll_handle),
                )
                .into_any_element()
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_query::{
        MarkerStatistics, MarkerSummary, SampleFrameSummary, summarize_call_tree,
    };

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

        let tree = summarize_call_tree(&markers);
        let expanded = visible_call_tree(&tree, &markers, &HashSet::new(), None);
        let paths: Vec<Vec<String>> = expanded
            .iter()
            .map(|(index, _)| markers[tree[*index].marker_index].path.clone())
            .collect();
        assert_eq!(
            paths,
            vec![
                vec!["Frame"],
                vec!["Frame", "GBuffer"],
                vec!["Frame", "GBuffer", "Opaque"],
                vec!["Frame", "Shadow"],
            ]
        );
        assert_eq!(tree[expanded[0].0].depth, 0);
        assert!(tree[expanded[0].0].has_children);
        assert_eq!(tree[expanded[1].0].depth, 1);
        assert_eq!(tree[expanded[2].0].depth, 2);

        let mut collapsed = HashSet::new();
        collapsed.insert((
            TrackDomain::Gpu,
            vec!["Frame".to_owned(), "GBuffer".to_owned()],
        ));
        let after = visible_call_tree(&tree, &markers, &collapsed, None);
        let paths_after: Vec<Vec<String>> = after
            .iter()
            .map(|(index, _)| markers[tree[*index].marker_index].path.clone())
            .collect();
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
        let tree = summarize_call_tree(&markers);
        let rows = visible_call_tree(&tree, &markers, &HashSet::new(), None);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            markers[tree[rows[0].0].marker_index].domain,
            TrackDomain::Cpu
        );
        assert_eq!(
            markers[tree[rows[1].0].marker_index].domain,
            TrackDomain::Gpu
        );
    }

    #[test]
    fn sample_call_tree_sorts_by_weight_and_collapses_callers() {
        let profile = SampleProfile {
            total_samples: 5,
            cpu_samples: 5,
            allocation_samples: 0,
            call_tree: vec![
                SampleFrameSummary {
                    kind: SampleKind::Cpu,
                    thread: "Render".into(),
                    path: vec!["Main".into()],
                    depth: 0,
                    self_samples: 0,
                    total_samples: 5,
                    latest_ns: 30,
                    has_children: true,
                },
                SampleFrameSummary {
                    kind: SampleKind::Cpu,
                    thread: "Render".into(),
                    path: vec!["Main".into(), "Scene".into()],
                    depth: 1,
                    self_samples: 0,
                    total_samples: 3,
                    latest_ns: 30,
                    has_children: true,
                },
                SampleFrameSummary {
                    kind: SampleKind::Cpu,
                    thread: "Render".into(),
                    path: vec!["Main".into(), "Scene".into(), "Draw".into()],
                    depth: 2,
                    self_samples: 3,
                    total_samples: 3,
                    latest_ns: 30,
                    has_children: false,
                },
                SampleFrameSummary {
                    kind: SampleKind::Cpu,
                    thread: "Render".into(),
                    path: vec!["Main".into(), "Upload".into()],
                    depth: 1,
                    self_samples: 2,
                    total_samples: 2,
                    latest_ns: 40,
                    has_children: false,
                },
            ],
            hotspots: Vec::new(),
        };
        let rows = visible_sample_call_tree(&profile, &HashSet::new());
        let paths = rows
            .iter()
            .map(|(index, _)| profile.call_tree[*index].path.join("/"))
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            ["Main", "Main/Scene", "Main/Scene/Draw", "Main/Upload"]
        );
        assert_eq!(profile.call_tree[rows[0].0].total_samples, 5);
        assert_eq!(profile.call_tree[rows[1].0].total_samples, 3);

        let collapsed = HashSet::from([(SampleKind::Cpu, "Render".into(), vec!["Main".into()])]);
        let rows = visible_sample_call_tree(&profile, &collapsed);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].1);
    }
}
