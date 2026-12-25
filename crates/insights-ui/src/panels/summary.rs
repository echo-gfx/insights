//! Summary and regression tables share virtual rows, marker identity and sorting.
use crate::{
    palette::{domain_ink, status_ink},
    session::{format_count, format_duration},
    theme::TimeUnit,
    workspace::{MarkerKey, Workspace},
};
use gpui_kit::component::{
    SelectionKey, Sizable, Size,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState},
    theme::{ActiveTheme, Theme},
};
use gpui_kit::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, IntoElement, Pixels, Render,
    SharedString, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use insights_i18n::{t, tf, tr};
use insights_ir::TrackDomain;
use insights_query::{
    MarkerDiff, MarkerSummary,
    comparison::{Metric, Status},
};
use std::{
    cmp::Ordering,
    hash::{Hash, Hasher},
    sync::Arc,
};

#[derive(Clone)]
enum Rows {
    Summary(Arc<Vec<MarkerSummary>>),
    Diff(Arc<Vec<MarkerDiff>>),
}
impl Rows {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Diff(a), Self::Diff(b)) => Arc::ptr_eq(a, b),
            (Self::Summary(a), Self::Summary(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
    fn len(&self) -> usize {
        match self {
            Self::Summary(r) => r.len(),
            Self::Diff(r) => r.len(),
        }
    }
    fn key(&self, i: usize) -> (TrackDomain, &[String]) {
        match self {
            Self::Summary(r) => (r[i].domain, &r[i].path),
            Self::Diff(r) => (r[i].domain, &r[i].path),
        }
    }
}

#[derive(Clone, PartialEq, Default)]
struct Filters {
    domain: Option<TrackDomain>,
    status: Option<Status>,
    query: String,
    hide_roots: bool,
    metric: Metric,
    threshold: f64,
    expanded: bool,
    unit: TimeUnit,
}
impl Filters {
    fn status(&self, rows: &Rows, i: usize) -> Option<Status> {
        if let Rows::Diff(r) = rows {
            Some(r[i].change(self.metric, self.threshold).status)
        } else {
            None
        }
    }
    fn accepts(&self, rows: &Rows, i: usize, hide_roots: bool) -> bool {
        let (domain, path) = rows.key(i);
        self.domain.is_none_or(|d| d == domain)
            && (!hide_roots || path.len() > 1)
            && (self.status.is_none() || self.status == self.status(rows, i))
            && (self.query.is_empty() || path.join(" / ").to_lowercase().contains(&self.query))
    }
}

type Definition = (&'static str, &'static str, f32);
const SUMMARY: &[Definition] = &[
    ("name", "Marker", 266.),
    ("total", "Total", 103.),
    ("self", "Self", 100.),
    ("calls", "Calls", 82.),
    ("mean", "Mean", 98.),
    ("p95", "P95", 98.),
    ("p99", "P99", 98.),
    ("share", "Total / max", 120.),
];
const DIFF: &[Definition] = &[
    ("name", "Marker", 275.),
    ("delta", "Δ time", 184.),
    ("percent", "Δ %", 96.),
    ("base", "Base", 105.),
    ("head", "Head", 105.),
    ("status", "Status", 120.),
    ("calls", "Δ calls", 96.),
    ("p95", "Δ P95", 110.),
    ("p99", "Δ P99", 110.),
];
const EXTRA: &[Definition] = &[
    ("p50", "P50", 100.),
    ("min", "Min", 100.),
    ("max", "Max", 100.),
];
const COUNTS: &[Definition] = &[
    ("base_calls", "Base calls", 110.),
    ("head_calls", "Head calls", 110.),
    ("mean", "Δ mean", 110.),
    ("p50", "Δ P50", 110.),
];

struct Markers {
    rows: Rows,
    filters: Filters,
    columns: Vec<Definition>,
    widths: std::collections::HashMap<&'static str, Pixels>,
    order: Vec<usize>,
    keys: Vec<u64>,
    highlighted: Option<usize>,
    sort: Vec<(SharedString, ColumnSort)>,
    scale: f64,
}
impl Markers {
    fn new(diff: bool) -> Self {
        let rows = if diff {
            Rows::Diff(Arc::default())
        } else {
            Rows::Summary(Arc::default())
        };
        Self {
            rows,
            columns: if diff { DIFF } else { SUMMARY }.to_vec(),
            filters: Filters::default(),
            order: vec![],
            sort: vec![],
            keys: vec![],
            highlighted: None,
            widths: Default::default(),
            scale: 1.,
        }
    }
    fn primary(&self) -> &'static str {
        match self.rows {
            Rows::Summary(_) => "total",
            Rows::Diff(_) => "delta",
        }
    }
    fn value(&self, index: usize, column: &str) -> Option<f64> {
        match &self.rows {
            Rows::Summary(rows) => {
                let row = &rows[index];
                Some(match column {
                    "calls" => row.stats.call_count as f64,
                    "total" | "share" => row.inclusive_time_ns as f64,
                    "self" => row.self_time_ns as f64,
                    "mean" => row.stats.mean_ns,
                    "min" => row.stats.min_ns as f64,
                    "max" => row.stats.max_ns as f64,
                    "p50" => row.stats.p50_ns as f64,
                    "p95" => row.stats.p95_ns as f64,
                    "p99" => row.stats.p99_ns as f64,
                    _ => return None,
                })
            }
            Rows::Diff(rows) => {
                let row = &rows[index];
                let metric = self.filters.metric;
                let change = |m| row.change(m, self.filters.threshold);
                match column {
                    "base" => row.base.map(|s| metric.value(s)),
                    "head" => row.head.map(|s| metric.value(s)),
                    "delta" => change(metric).delta_ns,
                    "percent" => change(metric).percent,
                    "status" => Some(change(metric).status as u8 as f64),
                    "calls" => row.call_count_delta.map(|n| n as f64),
                    "base_calls" => row.base.map(|s| s.call_count as f64),
                    "head_calls" => row.head.map(|s| s.call_count as f64),
                    "mean" => change(Metric::Mean).delta_ns,
                    "p50" => change(Metric::P50).delta_ns,
                    "p95" => change(Metric::P95).delta_ns,
                    "p99" => change(Metric::P99).delta_ns,
                    _ => None,
                }
            }
        }
    }
    fn compare(&self, a: usize, b: usize, col: &str, dir: ColumnSort) -> Ordering {
        let cmp = if col == "name" {
            self.rows.key(a).cmp(&self.rows.key(b))
        } else {
            match (self.value(a, col), self.value(b, col)) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                _ => Ordering::Equal,
            }
        };
        if dir == ColumnSort::Descending {
            cmp.reverse()
        } else {
            cmp
        }
    }
    fn sort_rows(&mut self) {
        let mut order = std::mem::take(&mut self.order);
        order.sort_unstable_by(|&a, &b| {
            for (col, dir) in &self.sort {
                let cmp = self.compare(a, b, col, *dir);
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
            self.compare(a, b, self.primary(), ColumnSort::Descending)
                .then_with(|| self.rows.key(a).cmp(&self.rows.key(b)))
        });
        self.order = order;
    }
    fn replace(&mut self, rows: Rows, filters: Filters) {
        if !self.rows.same(&rows) {
            self.keys = (0..rows.len())
                .map(|i| {
                    let mut hash = std::hash::DefaultHasher::new();
                    rows.key(i).hash(&mut hash);
                    hash.finish()
                })
                .collect();
            self.rows = rows;
        }
        self.filters = filters;
        let diff = matches!(self.rows, Rows::Diff(_));
        self.columns = if diff { DIFF } else { SUMMARY }.to_vec();
        if self.filters.expanded {
            self.columns
                .extend_from_slice(if diff { COUNTS } else { EXTRA })
        }
        self.sort
            .retain(|(col, _)| self.columns.iter().any(|(key, _, _)| *key == col.as_ref()));
        let hide =
            self.filters.hide_roots && (0..self.rows.len()).any(|i| self.rows.key(i).1.len() > 1);
        self.order = (0..self.rows.len())
            .filter(|&i| self.filters.accepts(&self.rows, i, hide))
            .collect();
        self.scale = self
            .order
            .iter()
            .filter_map(|&i| self.value(i, self.primary()))
            .map(f64::abs)
            .fold(1., f64::max);
        self.sort_rows();
    }
    fn label(&self, index: usize, key: &str) -> String {
        if key == "name" {
            let (domain, path) = self.rows.key(index);
            return format!("{}  {}", tr(domain.label()), path.join(" / "));
        }
        if let Some(status) = self.filters.status(&self.rows, index)
            && key == "status"
        {
            return crate::session::status_label(status).to_owned();
        }
        let Some(value) = self.value(index, key) else {
            return "—".into();
        };
        let diff = matches!(self.rows, Rows::Diff(_));
        match key {
            "percent" => format!("{value:+.2}%"),
            "share" => format!("{:.1}%", value / self.scale * 100.),
            "calls" if diff => format!("{value:+.0}"),
            "calls" | "base_calls" | "head_calls" => format_count(value as u64),
            _ => {
                let sign = if value > 0. && diff && !matches!(key, "base" | "head") {
                    "+"
                } else {
                    ""
                };
                format!("{sign}{}", format_duration(value, self.filters.unit))
            }
        }
    }
    fn row_text(&self, row: usize) -> Option<String> {
        let &index = self.order.get(row)?;
        Some(
            self.columns
                .iter()
                .map(|(key, _, _)| self.label(index, key))
                .collect::<Vec<_>>()
                .join("\t"),
        )
    }
}

impl TableDelegate for Markers {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        self.order.len()
    }
    fn row_key(&self, row: usize, _: &App) -> Option<SelectionKey> {
        self.order.get(row).map(|&i| self.keys[i].into())
    }
    fn column(&self, col: usize, _: &App) -> Column {
        let (key, title, width) = self.columns[col];
        let mut column = Column::new(key, tr(title))
            .width(self.widths.get(key).copied().unwrap_or(px(width)))
            .min_width(px(68.))
            .sortable()
            .resizable(true);
        if col == 0 {
            column = column.fixed_left().min_width(px(140.))
        } else if key != "status" {
            column = column.text_right()
        }
        if self.sort.is_empty() && key == self.primary() {
            column = column.descending()
        }
        column
    }
    fn perform_multi_sort(
        &mut self,
        columns: &[(SharedString, ColumnSort)],
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) {
        self.sort = columns.to_vec();
        self.sort_rows();
    }
    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(
            self.label(*self.order.get(row)?, self.columns.get(col)?.0)
                .into(),
        )
    }
    fn render_th(
        &mut self,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .w_full()
            .text_size(px(12.))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .child(tr(self.columns[col].1))
    }
    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .p_3()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(if self.rows.len() == 0 {
                t!("ui.summary.no_marker_statistics_in_this_range")
            } else {
                t!("ui.summary.no_matching_markers")
            })
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let i = self.order[row];
        let key = self.columns[col].0;
        let (domain, path) = self.rows.key(i);
        let base = div()
            .flex()
            .items_center()
            .gap_1p5()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .text_size(px(12.))
            .whitespace_nowrap();
        if key == "name" {
            let active = self.highlighted == Some(i);
            let name = path.last().cloned().unwrap_or_default();
            let parents = path[..path.len().saturating_sub(1)].join(" / ");
            let tip = path.join(" / ");
            return base
                .id(("marker", row))
                .debug_selector(|| format!("marker-row-{row}"))
                .child(domain_badge(theme, domain))
                .child(
                    div()
                        .text_color(theme.foreground)
                        .when(active, |el| {
                            el.text_color(theme.cyan)
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        })
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(name),
                )
                .when(!parents.is_empty(), |s| {
                    s.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme.muted_foreground)
                            .text_size(px(11.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(parents),
                    )
                })
                .tooltip(move |window, cx| {
                    crate::style::tooltip(tip.clone(), cx.theme()).build(window, cx)
                })
                .into_any_element();
        }
        let label = self.label(i, key);
        let status = self.filters.status(&self.rows, i);
        let ink = if matches!(key, "status" | "delta" | "percent") {
            status
                .map(|s| status_ink(theme, s))
                .unwrap_or(theme.foreground)
        } else {
            theme.foreground
        };
        if key == "status" {
            return base.text_color(ink).child(label).into_any_element();
        }
        let val = self.value(i, key);
        let ratio = val.unwrap_or(0.) / self.scale;
        let numeric = base
            .justify_end()
            .font_family(theme.mono_font_family.clone())
            .text_color(ink)
            .when(key == "delta" && val.is_some(), |s| {
                let width = (ratio.abs() as f32 * 32.).clamp(0., 32.);
                s.child(
                    div()
                        .relative()
                        .w(px(66.))
                        .h(px(12.))
                        .child(
                            div()
                                .absolute()
                                .left(px(32.))
                                .w(px(1.))
                                .h_full()
                                .bg(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .h(px(6.))
                                .w(px(width))
                                .left(px(if ratio < 0. { 32. - width } else { 33. }))
                                .bg(ink),
                        ),
                )
            })
            .when(key == "share", |s| {
                s.child(
                    div().w(px(44.)).h(px(5.)).bg(theme.muted).child(
                        div()
                            .w(px(44. * ratio as f32))
                            .h_full()
                            .bg(domain_ink(theme, domain)),
                    ),
                )
            });
        if let Some((value, unit)) = label.split_once(' ') {
            numeric
                .gap_0p5()
                .child(value.to_owned())
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .text_size(px(11.))
                        .child(unit.to_owned()),
                )
                .into_any_element()
        } else {
            numeric.child(label).into_any_element()
        }
    }
}

pub(crate) struct SummaryPanel {
    workspace: WeakEntity<Workspace>,
    input: Entity<InputState>,
    table: Entity<TableState<Markers>>,
    diff: bool,
    filters: Filters,
    synced: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl SummaryPanel {
    pub(crate) fn refresh_language(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            input.set_placeholder(t!("ui.summary.filter_paths"), window, cx)
        });
        self.table.update(cx, |table, cx| table.refresh(cx));
    }

    pub(crate) fn new(
        ws: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::create(ws, false, window, cx)
    }
    pub(crate) fn regressions(
        ws: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::create(ws, true, window, cx)
    }
    fn create(
        workspace: WeakEntity<Workspace>,
        diff: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("ui.summary.filter_paths")));
        let table = cx.new(|cx| {
            TableState::new(Markers::new(diff), window, cx)
                .multi_sort(true)
                .col_resizable(true)
                .col_movable(false)
                .row_selectable(true)
        });
        let filter = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filters.query = input.read(cx).value().trim().to_lowercase();
                cx.notify();
            }
        });
        let select = cx.subscribe(&table, |this, table, event: &TableEvent, cx| match event {
            TableEvent::ColumnWidthsChanged(widths) => table.update(cx, |state, _| {
                let d = state.delegate_mut();
                for ((key, _, _), width) in d.columns.iter().zip(widths) {
                    d.widths.insert(key, *width);
                }
            }),
            TableEvent::SelectRow(index) => {
                if this.synced.take() == Some(*index) {
                    return;
                }
                let d = table.read(cx).delegate();
                let Some(&i) = d.order.get(*index) else {
                    return;
                };
                let (domain, path) = d.rows.key(i);
                let key = MarkerKey {
                    domain,
                    path: path.to_vec(),
                };
                let _ = this.workspace.update(cx, |ws, cx| {
                    if this.diff {
                        ws.focus_pair(key, cx)
                    } else {
                        ws.focus_marker(key.domain, key.path, cx)
                    }
                });
            }
            _ => {}
        });
        Self {
            workspace,
            input,
            table,
            diff,
            filters: Filters::default(),
            synced: None,
            _subscriptions: vec![filter, select],
        }
    }
    fn copy(&self, cx: &mut Context<Self>) {
        let table = self.table.read(cx);
        if let Some(text) = table
            .selected_row()
            .and_then(|i| table.delegate().row_text(i))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}
impl Focusable for SummaryPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.table.focus_handle(cx)
    }
}
impl Render for SummaryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(ws) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let ws = ws.read(cx);
        let diff = self.diff;
        let width = ws.panel_width(if diff { "regressions" } else { "summary" }, window, cx);
        let (rows, selection, loading) = if diff {
            self.filters.metric = ws.pair.metric;
            self.filters.threshold = ws.pair.threshold;
            (
                Rows::Diff(ws.pair.rows.clone()),
                ws.pair.selected.clone(),
                ws.pair.loading,
            )
        } else {
            self.filters.domain = ws.domain_filter;
            (
                Rows::Summary(ws.active_markers()),
                ws.selection.clone(),
                ws.active_time_range.is_some() && ws.scoped_markers.is_none(),
            )
        };
        self.filters.unit = ws.prefs.time_unit;
        let scope = if diff {
            ws.pair.scope.map(|r| r[0])
        } else {
            ws.active_time_range
        };
        let filters = self.filters.clone();
        let range_label = scope.map(|(lo, hi)| {
            tf!(
                "ui.summary.range_x",
                v = format_duration((hi - lo) as f64, filters.unit)
            )
        });
        let table = self.table.clone();
        let count = table.update(cx, |table, cx| {
            let d = table.delegate_mut();
            if !d.rows.same(&rows) || d.filters != filters {
                d.replace(rows, filters.clone());
                table.refresh(cx);
            }
            let d = table.delegate();
            let count = d.order.len();
            let target = selection.as_ref().and_then(|key| {
                d.order
                    .iter()
                    .position(|&i| d.rows.key(i) == (key.domain, key.path.as_slice()))
            });
            // The workspace keeps its selection when the timeline takes focus.
            // Store the source index so the emphasis follows header sorts too.
            let highlighted = target.map(|row| d.order[row]);
            if d.highlighted != highlighted {
                table.delegate_mut().highlighted = highlighted;
                cx.notify();
            }
            if target != table.selected_row() {
                if let Some(i) = target {
                    self.synced = Some(i);
                    table.set_selected_row(i, cx);
                    table.scroll_to_row(i, cx);
                } else {
                    table.clear_selection(cx)
                }
            }
            count
        });
        let theme = crate::style::ChromeStyle::panel_theme(cx.theme());
        let colors = crate::style::ChromeStyle::new(&theme);
        let domain = filters.domain;
        let status = filters.status;
        let compact = width < 800.;
        let mut controls = div()
            .id("marker-controls")
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.))
            .flex_shrink_0()
            .px_2()
            .overflow_x_scroll()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .text_xs()
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(if width < 600. {
                        88.
                    } else if compact {
                        108.
                    } else {
                        162.
                    }))
                    .child(
                        Styled::h(Input::new(&self.input).xsmall(), crate::style::CONTROL)
                            .rounded(crate::style::BUTTON_RADIUS)
                            .bg(colors.field)
                            .border_color(colors.border),
                    ),
            )
            .child(
                Button::new("domain")
                    .rounded(crate::style::BUTTON_RADIUS)
                    .ghost()
                    .xsmall()
                    .label(tr(domain.map_or("All domains", TrackDomain::label)))
                    .tooltip(t!("ui.summary.cycle_all_domains_gpu_cpu_and_other"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = match domain {
                            None => Some(TrackDomain::Gpu),
                            Some(TrackDomain::Gpu) => Some(TrackDomain::Cpu),
                            Some(TrackDomain::Cpu) => Some(TrackDomain::Other),
                            _ => None,
                        };
                        if diff {
                            this.filters.domain = next;
                            cx.notify()
                        } else {
                            let _ = this
                                .workspace
                                .update(cx, |ws, cx| ws.set_domain_filter(next, cx));
                        }
                    })),
            );
        if diff {
            for (name, metric) in [
                ("Mean", Metric::Mean),
                ("P50", Metric::P50),
                ("P95", Metric::P95),
                ("P99", Metric::P99),
            ] {
                let ws = self.workspace.clone();
                controls = controls.child(
                    Button::new(name)
                        .rounded(crate::style::BUTTON_RADIUS)
                        .xsmall()
                        .ghost()
                        .toggled(metric == filters.metric)
                        .when(metric == filters.metric, |s| {
                            s.bg(colors.selected).text_color(colors.accent)
                        })
                        .label(tr(name))
                        .on_click(move |_, _, cx| {
                            let _ = ws.update(cx, |ws, cx| ws.set_pair_metric(metric, cx));
                        }),
                );
            }
            let ws = self.workspace.clone();
            controls = controls
                .child(
                    Button::new("status")
                        .rounded(crate::style::BUTTON_RADIUS)
                        .ghost()
                        .xsmall()
                        .label(status.map_or_else(
                            || t!("ui.summary.all_changes").into(),
                            |s| crate::session::status_label(s).to_owned(),
                        ))
                        .tooltip(t!("ui.summary.filter_by_change_status"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filters.status = match status {
                                None => Some(Status::Regression),
                                Some(Status::Regression) => Some(Status::Improvement),
                                Some(Status::Improvement) => Some(Status::Added),
                                Some(Status::Added) => Some(Status::Removed),
                                Some(Status::Removed) => Some(Status::Stable),
                                _ => None,
                            };
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("threshold")
                        .rounded(crate::style::BUTTON_RADIUS)
                        .ghost()
                        .xsmall()
                        .label(format!("±{}%", filters.threshold))
                        .tooltip(t!("ui.summary.cycle_noise_threshold_0_pct_1_pct_5"))
                        .on_click(move |_, _, cx| {
                            let _ = ws.update(cx, |ws, cx| {
                                ws.pair.threshold = match ws.pair.threshold as u32 {
                                    0 => 1.,
                                    1 => 5.,
                                    5 => 10.,
                                    _ => 0.,
                                };
                                ws.notify_compare(cx);
                            });
                        }),
                );
        } else {
            controls = controls.child(
                Button::new("hide-roots")
                    .rounded(crate::style::BUTTON_RADIUS)
                    .ghost()
                    .xsmall()
                    .label(if filters.hide_roots {
                        t!("ui.summary.show_roots")
                    } else {
                        t!("ui.summary.hide_roots")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.filters.hide_roots = !this.filters.hide_roots;
                        cx.notify();
                    })),
            );
        }
        let ws = self.workspace.clone();
        controls = controls
            .when_some(range_label, |s, label| {
                s.child(Button::new("clear-scope").xsmall().label(label).on_click(
                    move |_, _, cx| {
                        let _ = ws.update(cx, |ws, cx| {
                            if diff {
                                ws.compare_selection(cx)
                            } else {
                                ws.clear_time_range(cx)
                            }
                        });
                    },
                ))
            })
            .child(div().flex_1())
            .when(!compact, |s| {
                s.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .whitespace_nowrap()
                        .child(if loading {
                            t!("ui.summary.computing").into()
                        } else {
                            tf!("ui.summary.markers", count = count)
                        }),
                )
            })
            .child(
                Button::new("columns")
                    .rounded(crate::style::BUTTON_RADIUS)
                    .ghost()
                    .xsmall()
                    .label(if filters.expanded {
                        t!("ui.summary.fewer_columns")
                    } else {
                        t!("ui.summary.columns")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.filters.expanded = !this.filters.expanded;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("copy-row")
                    .rounded(crate::style::BUTTON_RADIUS)
                    .ghost()
                    .xsmall()
                    .label(t!("ui.summary.copy"))
                    .tooltip(t!("ui.summary.copy_the_selected_row_as_tab"))
                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
            );
        div()
            .id(if diff { "regressions" } else { "summary" })
            .on_action(cx.listener(|this, _: &crate::actions::CopyMarkerRow, _, cx| this.copy(cx)))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(controls)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(!loading, |el| {
                        el.child(
                            DataTable::new(&self.table)
                                .with_size(Size::Size(px(24.)))
                                .header_row_height(px(25.))
                                .bordered(false)
                                .stripe(false)
                                .scroll_bounce(false),
                        )
                    })
                    .when(loading, |el| {
                        el.child(
                            div()
                                .p_3()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t!("ui.common.computing_statistics")),
                        )
                    }),
            )
            .into_any_element()
    }
}

pub(super) fn domain_badge(theme: &Theme, domain: TrackDomain) -> impl IntoElement {
    let color = domain_ink(theme, domain);
    div()
        .flex_shrink_0()
        .px_1()
        .rounded(theme.radius)
        .bg(color.opacity(0.1))
        .font_family(theme.mono_font_family.clone())
        .text_size(px(10.))
        .text_color(color)
        .child(tr(domain.label()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_query::{MarkerStatistics, diff_summaries};
    fn fixtures() -> Rows {
        let record = |domain, name: &str, mean, p95, p99| MarkerSummary {
            domain,
            path: vec!["Render".into(), name.into()],
            inclusive_time_ns: mean,
            self_time_ns: mean,
            stats: MarkerStatistics {
                mean_ns: mean as f64,
                min_ns: 0,
                max_ns: p99,
                p50_ns: mean,
                p95_ns: p95,
                p99_ns: p99,
                call_count: 1,
            },
        };
        use TrackDomain::*;
        Rows::Diff(Arc::new(diff_summaries(
            &[
                record(Gpu, "Draw", 100, 120, 150),
                record(Cpu, "Draw", 100, 120, 150),
                record(Gpu, "Lighting", 100, 120, 150),
                record(Gpu, "Old", 100, 120, 150),
            ],
            &[
                record(Gpu, "Draw", 110, 140, 220),
                record(Cpu, "Draw", 120, 130, 160),
                record(Gpu, "Lighting", 10, 180, 200),
                record(Cpu, "New", 100, 120, 150),
            ],
        )))
    }
    #[test]
    fn signed_delta_sort_uses_the_selected_statistic_and_keeps_missing_rows_last() {
        let rows = fixtures();
        let mut d = Markers::new(true);
        for (metric, domain, name) in [
            (Metric::Mean, TrackDomain::Cpu, "Draw"),
            (Metric::P95, TrackDomain::Gpu, "Lighting"),
            (Metric::P99, TrackDomain::Gpu, "Draw"),
        ] {
            d.replace(
                rows.clone(),
                Filters {
                    metric,
                    ..Default::default()
                },
            );
            let (top, path) = d.rows.key(d.order[0]);
            assert_eq!((top, path[1].as_str()), (domain, name));
            assert!(d.order[3..].iter().all(|&i| d.value(i, "delta").is_none()));
        }
        d.sort = vec![("delta".into(), ColumnSort::Ascending)];
        d.replace(rows, Filters::default());
        assert_eq!(d.value(d.order[0], "delta"), Some(-90.));
        assert!(d.order[3..].iter().all(|&i| d.value(i, "delta").is_none()));
    }
    #[test]
    fn duplicate_names_remain_distinct_after_filtering_and_sorting() {
        let rows = fixtures();
        let mut d = Markers::new(true);
        d.replace(
            rows.clone(),
            Filters {
                query: "render / draw".into(),
                ..Default::default()
            },
        );
        assert_eq!(d.order.len(), 2);
        let gpu_key = d.keys[d.order[1]];
        assert_ne!(gpu_key, d.keys[d.order[0]]);
        d.replace(
            rows,
            Filters {
                domain: Some(TrackDomain::Gpu),
                status: Some(Status::Regression),
                ..Default::default()
            },
        );
        assert_eq!(d.order.len(), 1);
        assert_eq!(d.keys[d.order[0]], gpu_key);
        assert!(d.row_text(0).unwrap().starts_with("GPU  Render / Draw"));
    }
}
