//! Virtualized marker table model, filtering, multi-column sorting, and cell rendering.

use std::{
    cmp::Ordering,
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::Arc,
};

use gpui_kit::component::{
    SelectionKey,
    table::{Column, ColumnSort, TableDelegate, TableState},
    theme::{ActiveTheme, Theme},
};
use gpui_kit::{App, Context, IntoElement, Pixels, SharedString, Window, div, prelude::*, px};
use insights_i18n::{t, tr};
use insights_model::TrackDomain;
use insights_query::{
    MarkerDiff, MarkerSummary,
    comparison::{Metric, Status},
};

use crate::{
    palette::{domain_ink, status_ink},
    session::{format_count, format_duration},
    theme::TimeUnit,
};

#[derive(Clone)]
pub(super) enum Rows {
    Summary(Arc<Vec<MarkerSummary>>),
    Diff(Arc<Vec<MarkerDiff>>),
}

impl Rows {
    pub(super) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Diff(a), Self::Diff(b)) => Arc::ptr_eq(a, b),
            (Self::Summary(a), Self::Summary(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Summary(r) => r.len(),
            Self::Diff(r) => r.len(),
        }
    }

    pub(super) fn key(&self, i: usize) -> (TrackDomain, &[String]) {
        match self {
            Self::Summary(r) => (r[i].domain, &r[i].path),
            Self::Diff(r) => (r[i].domain, &r[i].path),
        }
    }

    pub(super) fn selection_key(&self, i: usize) -> u64 {
        let mut hash = std::hash::DefaultHasher::new();
        self.key(i).hash(&mut hash);
        hash.finish()
    }
}

#[derive(Clone, PartialEq, Default)]
pub(super) struct Filters {
    pub domain: Option<TrackDomain>,
    pub status: Option<Status>,
    pub query: String,
    pub hide_roots: bool,
    pub metric: Metric,
    pub threshold: f64,
    pub expanded: bool,
    pub unit: TimeUnit,
}

impl Filters {
    pub(super) fn status(&self, rows: &Rows, i: usize) -> Option<Status> {
        if let Rows::Diff(r) = rows {
            Some(r[i].change(self.metric, self.threshold).status)
        } else {
            None
        }
    }

    pub(super) fn accepts(&self, rows: &Rows, i: usize, hide_roots: bool) -> bool {
        let (domain, path) = rows.key(i);
        self.domain.is_none_or(|d| d == domain)
            && (!hide_roots || path.len() > 1)
            && (self.status.is_none() || self.status == self.status(rows, i))
            && (self.query.is_empty() || path.join(" / ").to_lowercase().contains(&self.query))
    }
}

pub(super) type Definition = (&'static str, &'static str, f32);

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

pub(super) struct Markers {
    pub rows: Rows,
    pub filters: Filters,
    pub columns: Vec<Definition>,
    pub widths: HashMap<&'static str, Pixels>,
    pub order: Vec<usize>,
    pub highlighted: Option<usize>,
    pub sort: Vec<(SharedString, ColumnSort)>,
    scale: f64,
}

impl Markers {
    pub(super) fn new(diff: bool) -> Self {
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

    pub(super) fn value(&self, index: usize, column: &str) -> Option<f64> {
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

    pub(super) fn replace(&mut self, rows: Rows, filters: Filters) {
        self.rows = rows;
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
        self.order.clear();
        let indices = 0..self.rows.len();
        if !hide
            && self.filters.domain.is_none()
            && self.filters.status.is_none()
            && self.filters.query.is_empty()
        {
            self.order.extend(indices);
        } else {
            self.order
                .extend(indices.filter(|&i| self.filters.accepts(&self.rows, i, hide)));
        }
        // SessionAnalysis already publishes summaries in default table order.
        // Filtering preserves that order, even for equal inclusive times.
        if !diff && self.sort.is_empty() {
            self.scale = self
                .order
                .first()
                .and_then(|&i| self.value(i, "total"))
                .unwrap_or_default()
                .max(1.);
            return;
        }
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

    pub(super) fn row_text(&self, row: usize) -> Option<String> {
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
        self.order
            .get(row)
            .map(|&i| self.rows.selection_key(i).into())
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
                            el.text_color(theme.primary)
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

pub(in crate::panels) fn domain_badge(
    theme: &Theme,
    domain: TrackDomain,
) -> impl IntoElement + use<> {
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
