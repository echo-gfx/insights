//! Bottom drawer tab: Bottom-Up self-time hotspot table with expandable
//! inverted caller stacks, virtual scrolling, and click-to-focus navigation.

use insights_i18n::{t, tf};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, ElementId, FocusHandle, Focusable, FontWeight,
    IntoElement, Render, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px,
    uniform_list,
};
use insights_model::TrackDomain;
use insights_query::{BottomUpEntry, SampleHotspot, SampleProfile};

use crate::session::{format_count, format_duration};
use crate::workspace::{AnalysisQuery, Workspace};

use super::profile_tree::{profile_empty_state, profile_table_header};
use super::summary::domain_badge;
use super::{AnalysisMode, analysis_source_switch};

type EntryKey = (TrackDomain, String);
type VisibleRows = Rc<Vec<BottomUpRow>>;

#[derive(Debug)]
enum BottomUpRow {
    Entry {
        entry_index: usize,
        has_callers: bool,
        is_expanded: bool,
        domain_self_total_ns: u64,
    },
    Caller {
        entry_index: usize,
        caller_index: usize,
        entry_self_total_ns: u64,
    },
}

struct BottomUpRenderContext<'a> {
    entries: &'a [BottomUpEntry],
    selection: Option<&'a crate::workspace::MarkerKey>,
    time_unit: crate::theme::TimeUnit,
    theme: &'a gpui_kit::component::theme::Theme,
    workspace: &'a WeakEntity<Workspace>,
    panel: &'a WeakEntity<BottomUpPanel>,
}

struct BottomUpRowsCache {
    entries: std::sync::Arc<Vec<BottomUpEntry>>,
    expanded_generation: u64,
    domain_filter: Option<TrackDomain>,
    rows: VisibleRows,
}

fn build_bottom_up_rows(
    entries: &[BottomUpEntry],
    expanded: &HashSet<EntryKey>,
    domain_filter: Option<TrackDomain>,
) -> Vec<BottomUpRow> {
    let mut domain_totals: HashMap<TrackDomain, u64> = HashMap::new();
    for entry in entries {
        if domain_filter.is_some_and(|domain| domain != entry.domain) {
            continue;
        }
        *domain_totals.entry(entry.domain).or_insert(0) = domain_totals
            .get(&entry.domain)
            .copied()
            .unwrap_or(0)
            .saturating_add(entry.self_time_ns);
    }

    let mut rows = Vec::with_capacity(entries.len());
    for (entry_index, entry) in entries.iter().enumerate() {
        if domain_filter.is_some_and(|domain| domain != entry.domain) {
            continue;
        }
        let key = (entry.domain, entry.name.clone());
        let has_callers = !entry.callers.is_empty();
        let is_expanded = has_callers && expanded.contains(&key);
        let domain_self_total_ns = domain_totals
            .get(&entry.domain)
            .copied()
            .unwrap_or(1)
            .max(1);
        let entry_self_total_ns = entry.self_time_ns.max(1);
        rows.push(BottomUpRow::Entry {
            entry_index,
            has_callers,
            is_expanded,
            domain_self_total_ns,
        });
        if is_expanded {
            for caller_index in 0..entry.callers.len() {
                rows.push(BottomUpRow::Caller {
                    entry_index,
                    caller_index,
                    entry_self_total_ns,
                });
            }
        }
    }
    rows
}

pub(crate) struct BottomUpPanel {
    workspace: WeakEntity<Workspace>,
    expanded: HashSet<EntryKey>,
    expanded_generation: u64,
    rows_cache: Option<BottomUpRowsCache>,
    scroll_handle: UniformListScrollHandle,
    focus: FocusHandle,
}

impl BottomUpPanel {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            expanded: HashSet::new(),
            expanded_generation: 0,
            rows_cache: None,
            scroll_handle: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    fn toggle_entry(&mut self, key: EntryKey, cx: &mut Context<Self>) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.expanded_generation = self.expanded_generation.wrapping_add(1);
        cx.notify();
    }

    fn visible_rows(
        &mut self,
        entries: &std::sync::Arc<Vec<BottomUpEntry>>,
        domain_filter: Option<TrackDomain>,
    ) -> VisibleRows {
        if let Some(cache) = &self.rows_cache
            && std::sync::Arc::ptr_eq(&cache.entries, entries)
            && cache.expanded_generation == self.expanded_generation
            && cache.domain_filter == domain_filter
        {
            return cache.rows.clone();
        }
        let rows = Rc::new(build_bottom_up_rows(entries, &self.expanded, domain_filter));
        self.rows_cache = Some(BottomUpRowsCache {
            entries: entries.clone(),
            expanded_generation: self.expanded_generation,
            domain_filter,
            rows: rows.clone(),
        });
        rows
    }
}

impl Focusable for BottomUpPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BottomUpPanel {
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
            return render_sample_hotspots(
                profile,
                domain_filter,
                &self.workspace,
                source_switch
                    .element
                    .expect("sample mode has a source switch"),
                cx,
            );
        }

        let Some(bottom_up) = analysis.cached_bottom_up() else {
            let _ = self.workspace.update(cx, |ws, cx| {
                ws.prepare_analysis_view(analysis.clone(), AnalysisQuery::BottomUp, cx);
            });
            return super::analysis_pending(&self.workspace, None, cx);
        };
        let visible_rows = self.visible_rows(&bottom_up, domain_filter);
        let row_count = visible_rows.len();
        let workspace = self.workspace.clone();
        let row_theme = theme.clone();
        let this_entity = cx.entity().downgrade();
        let rows_entries = bottom_up;

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.table)
            .children(super::analysis_scope(&self.workspace, cx))
            .when_some(source_switch.element, |this, switch| this.child(switch))
            .child(profile_table_header(
                theme,
                t!("ui.bottom_up.self_time_hotspot_callers"),
                &[
                    (t!("ui.common.calls"), px(72.)),
                    (t!("ui.common.self_mean"), px(88.)),
                    (t!("ui.common.self_total"), px(90.)),
                    (t!("ui.common.incl_total"), px(90.)),
                    (t!("ui.bottom_up.self_share"), px(136.)),
                ],
            ))
            .child(if row_count == 0 {
                profile_empty_state(theme)
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        uniform_list("bottomup-list", row_count, move |range, _, _| {
                            range
                                .map(|idx| -> AnyElement {
                                    render_bottom_up_row(
                                        idx,
                                        &visible_rows[idx],
                                        BottomUpRenderContext {
                                            entries: &rows_entries,
                                            selection: selection.as_ref(),
                                            time_unit,
                                            theme: &row_theme,
                                            workspace: &workspace,
                                            panel: &this_entity,
                                        },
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

fn render_sample_hotspots(
    profile: std::sync::Arc<SampleProfile>,
    domain_filter: Option<TrackDomain>,
    workspace: &WeakEntity<Workspace>,
    source_switch: gpui_kit::AnyElement,
    cx: &mut Context<BottomUpPanel>,
) -> AnyElement {
    let theme = cx.theme();
    let indices = profile
        .hotspots
        .iter()
        .enumerate()
        .filter(|(_, hotspot)| {
            domain_filter.is_none_or(|domain| domain == TrackDomain::Cpu)
                && hotspot.self_samples > 0
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let row_count = indices.len();
    let profile_rows = profile.clone();
    let workspace = workspace.clone();
    let row_theme = theme.clone();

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
                .child(div().flex_1().child(t!("ui.sampling.hot_functions")))
                .child(
                    div()
                        .w(px(76.))
                        .text_right()
                        .child(t!("ui.sampling.self_samples")),
                )
                .child(
                    div()
                        .w(px(76.))
                        .text_right()
                        .child(t!("ui.sampling.total_samples")),
                )
                .child(
                    div()
                        .w(px(120.))
                        .text_right()
                        .child(t!("ui.bottom_up.self_share")),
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
                    uniform_list("sample-hotspots", row_count, move |range, _, _| {
                        range
                            .map(|row| {
                                render_sample_hotspot(
                                    row,
                                    &profile_rows.hotspots[indices[row]],
                                    &profile_rows,
                                    &row_theme,
                                    &workspace,
                                )
                            })
                            .collect()
                    })
                    .size_full(),
                )
                .into_any_element()
        })
        .into_any_element()
}

fn render_sample_hotspot(
    index: usize,
    hotspot: &SampleHotspot,
    profile: &SampleProfile,
    theme: &gpui_kit::component::theme::Theme,
    workspace: &WeakEntity<Workspace>,
) -> AnyElement {
    let total = match hotspot.kind {
        insights_model::SampleKind::Cpu => profile.cpu_samples,
        insights_model::SampleKind::Allocation => profile.allocation_samples,
    };
    let share = (hotspot.self_samples as f64 / total.max(1) as f64 * 100.0).clamp(0.0, 100.0);
    let fill_px = (64.0 * (share / 100.0) as f32).max(if share > 0.0 { 2.0 } else { 0.0 });
    let latest_sample = hotspot.latest_ns;
    let kind_label = match hotspot.kind {
        insights_model::SampleKind::Cpu => t!("ui.sampling.cpu"),
        insights_model::SampleKind::Allocation => t!("ui.sampling.allocation"),
    };
    let stack = hotspot.representative_stack.join(" → ");
    let ws = workspace.clone();

    div()
        .id(ElementId::Name(format!("sample-hotspot-{index}").into()))
        .w_full()
        .h(px(38.))
        .px_3()
        .flex()
        .items_center()
        .gap_3()
        .border_b_1()
        .border_color(theme.table_row_border)
        .text_xs()
        .cursor_pointer()
        .when(index % 2 == 1, |el| el.bg(theme.table_even))
        .hover(|style| style.bg(theme.table_hover))
        .on_click(move |_, _, cx| super::focus_sample_timestamp(&ws, latest_sample, cx))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(9.))
                                .text_color(theme.cyan)
                                .child(kind_label),
                        )
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .text_ellipsis()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(hotspot.function.clone()),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(theme.muted_foreground)
                        .text_ellipsis()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(format!("{} · {}", hotspot.thread, stack)),
                ),
        )
        .child(
            div()
                .w(px(76.))
                .flex_shrink_0()
                .font_family(theme.mono_font_family.clone())
                .text_right()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(format_count(hotspot.self_samples)),
        )
        .child(
            div()
                .w(px(76.))
                .flex_shrink_0()
                .font_family(theme.mono_font_family.clone())
                .text_right()
                .text_color(theme.muted_foreground)
                .child(format_count(hotspot.total_samples)),
        )
        .child(
            div()
                .w(px(120.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    div()
                        .w(px(64.))
                        .h(px(6.))
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .overflow_hidden()
                        .child(div().w(px(fill_px)).h_full().bg(theme.cyan)),
                )
                .child(
                    div()
                        .w(px(42.))
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format!("{share:.1}%")),
                ),
        )
        .into_any_element()
}

fn render_bottom_up_row(
    idx: usize,
    row: &BottomUpRow,
    context: BottomUpRenderContext<'_>,
) -> AnyElement {
    let BottomUpRenderContext {
        entries,
        selection,
        time_unit,
        theme,
        workspace,
        panel,
    } = context;
    match row {
        BottomUpRow::Entry {
            entry_index,
            has_callers,
            is_expanded,
            domain_self_total_ns,
        } => {
            let entry = &entries[*entry_index];
            let toggle_key = (entry.domain, entry.name.clone());
            let focus_path = entry
                .callers
                .first()
                .map(|c| c.full_path.clone())
                .unwrap_or_else(|| vec![entry.name.clone()]);
            let domain = entry.domain;
            let is_selected =
                selection.is_some_and(|s| s.domain == domain && s.path.last() == Some(&entry.name));
            let pct = (entry.self_time_ns as f64 / (*domain_self_total_ns).max(1) as f64 * 100.0)
                .clamp(0.0, 100.0);
            let fill_px = (72.0 * (pct / 100.0) as f32).max(if pct > 0.0 { 2.0 } else { 0.0 });
            let ws = workspace.clone();
            let entity = panel.clone();
            let caller_count = entry.callers.len();

            div()
                .id(ElementId::Name(format!("bottomup-row-{idx}").into()))
                .w_full()
                .h(px(26.))
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(theme.table_row_border)
                .text_xs()
                .cursor_pointer()
                .when(is_selected, |this| this.bg(theme.sidebar_accent))
                .when(!is_selected, |this| {
                    this.when(idx % 2 == 1, |el| el.bg(theme.table_even))
                        .hover(|style| style.bg(theme.table_hover))
                })
                .on_click(move |_, _, cx| super::focus_marker(&ws, domain, focus_path.clone(), cx))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .overflow_hidden()
                        .child(if *has_callers {
                            div()
                                .id(ElementId::Name(format!("bottomup-toggle-{idx}").into()))
                                .size(px(18.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(theme.radius)
                                .hover(|style| style.bg(theme.accent))
                                .on_click(move |_: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    let _ = entity.update(cx, |this, cx| {
                                        this.toggle_entry(toggle_key.clone(), cx);
                                    });
                                })
                                .child(
                                    Icon::new(if *is_expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size_3()
                                    .text_color(theme.muted_foreground),
                                )
                                .into_any_element()
                        } else {
                            div().w(px(18.)).flex_shrink_0().into_any_element()
                        })
                        .child(domain_badge(theme, entry.domain))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_selected {
                                    theme.sidebar_accent_foreground
                                } else {
                                    theme.foreground
                                })
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(entry.name.clone()),
                        )
                        .when(caller_count > 1, |this| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .child(tf!(
                                        "ui.bottom_up.callers",
                                        caller_count = caller_count
                                    )),
                            )
                        }),
                )
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format_count(entry.call_count)),
                )
                .child(
                    div()
                        .w(px(88.))
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format_duration(entry.mean_self_ns, time_unit)),
                )
                .child(
                    div()
                        .w(px(90.))
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(format_duration(entry.self_time_ns as f64, time_unit)),
                )
                .child(
                    div()
                        .w(px(90.))
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format_duration(entry.inclusive_time_ns as f64, time_unit)),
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
                                .rounded(theme.radius)
                                .bg(theme.muted)
                                .overflow_hidden()
                                .child(div().w(px(fill_px)).h_full().bg(theme.cyan)),
                        )
                        .child(
                            div()
                                .w(px(50.))
                                .font_family(theme.mono_font_family.clone())
                                .text_right()
                                .text_color(theme.muted_foreground)
                                .child(format!("{pct:.1}%")),
                        ),
                )
                .into_any_element()
        }
        BottomUpRow::Caller {
            entry_index,
            caller_index,
            entry_self_total_ns,
        } => {
            let entry = &entries[*entry_index];
            let caller = &entry.callers[*caller_index];
            let focus_path = caller.full_path.clone();
            let domain = entry.domain;
            let is_selected = selection.is_some_and(|s| s.domain == domain && s.path == focus_path);
            let caller_label = if caller.caller_path.is_empty() {
                t!("ui.bottom_up.from_root").to_owned()
            } else {
                format!("← {}", caller.caller_path.join(" / "))
            };
            let self_mean = caller.self_time_ns as f64 / caller.call_count.max(1) as f64;
            let pct = (caller.self_time_ns as f64 / (*entry_self_total_ns).max(1) as f64 * 100.0)
                .clamp(0.0, 100.0);
            let fill_px = (72.0 * (pct / 100.0) as f32).max(if pct > 0.0 { 2.0 } else { 0.0 });
            let ws = workspace.clone();

            div()
                .id(ElementId::Name(format!("bottomup-row-{idx}").into()))
                .w_full()
                .h(px(24.))
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(theme.table_row_border)
                .text_xs()
                .cursor_pointer()
                .when(is_selected, |this| this.bg(theme.sidebar_accent))
                .when(!is_selected, |this| {
                    this.bg(theme.sidebar.opacity(0.45))
                        .hover(|style| style.bg(theme.table_hover))
                })
                .on_click(move |_, _, cx| super::focus_marker(&ws, domain, focus_path.clone(), cx))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .pl(px(28.))
                        .text_color(theme.muted_foreground)
                        .text_ellipsis()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(caller_label),
                )
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format_count(caller.call_count)),
                )
                .child(
                    div()
                        .w(px(88.))
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format_duration(self_mean, time_unit)),
                )
                .child(
                    div()
                        .w(px(90.))
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .text_color(theme.foreground)
                        .child(format_duration(caller.self_time_ns as f64, time_unit)),
                )
                .child(
                    div()
                        .w(px(90.))
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format_duration(caller.inclusive_time_ns as f64, time_unit)),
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
                                .h(px(5.))
                                .rounded(theme.radius)
                                .bg(theme.muted)
                                .overflow_hidden()
                                .child(div().w(px(fill_px)).h_full().bg(theme.cyan.opacity(0.65))),
                        )
                        .child(
                            div()
                                .w(px(50.))
                                .font_family(theme.mono_font_family.clone())
                                .text_right()
                                .text_color(theme.muted_foreground)
                                .child(format!("{pct:.1}%")),
                        ),
                )
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_query::{MarkerStatistics, MarkerSummary, summarize_bottom_up};

    fn mk_marker(domain: TrackDomain, path: &[&str], self_ns: u64) -> MarkerSummary {
        MarkerSummary {
            domain,
            path: path.iter().map(|s| (*s).to_owned()).collect(),
            self_time_ns: self_ns,
            inclusive_time_ns: self_ns,
            stats: MarkerStatistics {
                mean_ns: self_ns as f64,
                min_ns: self_ns,
                max_ns: self_ns,
                p50_ns: self_ns,
                p95_ns: self_ns,
                p99_ns: self_ns,
                call_count: 1,
            },
        }
    }

    #[test]
    fn bottom_up_rows_expand_callers_in_self_time_order() {
        let markers = vec![
            mk_marker(TrackDomain::Gpu, &["Frame", "ShadowPass", "Draw"], 200),
            mk_marker(TrackDomain::Gpu, &["Frame", "GBuffer", "Draw"], 800),
            mk_marker(TrackDomain::Gpu, &["Frame", "PostProcess", "Resolve"], 300),
        ];
        let entries = summarize_bottom_up(&markers);
        let collapsed = build_bottom_up_rows(&entries, &HashSet::new(), None);
        assert_eq!(collapsed.len(), 2);

        let mut expanded_keys = HashSet::new();
        expanded_keys.insert((TrackDomain::Gpu, "Draw".to_owned()));
        let expanded = build_bottom_up_rows(&entries, &expanded_keys, None);
        assert_eq!(expanded.len(), 4);
        assert!(matches!(
            &expanded[1],
            BottomUpRow::Caller { entry_index, caller_index, .. }
                if entries[*entry_index].callers[*caller_index].caller_path == vec!["Frame", "GBuffer"]
        ));
        assert!(matches!(
            &expanded[2],
            BottomUpRow::Caller { entry_index, caller_index, .. }
                if entries[*entry_index].callers[*caller_index].caller_path == vec!["Frame", "ShadowPass"]
        ));
    }
}
