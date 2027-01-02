//! Summary and regression tables share virtual rows, marker identity and sorting.

mod table;
#[cfg(test)]
mod tests;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable, Sizable, Size,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    table::{DataTable, TableEvent, TableState},
    theme::ActiveTheme,
};
use gpui_kit::{
    Anchor, App, ClipboardItem, Context, Entity, FocusHandle, Focusable, IntoElement, Render,
    SharedString, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use insights_i18n::{t, tf, tr};
use insights_model::TrackDomain;
use insights_query::comparison::{Metric, Status};

use crate::{
    session::format_duration,
    workspace::{MarkerKey, Workspace},
};

pub(in crate::panels) use table::domain_badge;
use table::{Filters, Markers, Rows};

const METRICS: &[Metric] = &[Metric::Mean, Metric::P50, Metric::P95, Metric::P99];

fn metric_name(metric: Metric) -> &'static str {
    match metric {
        Metric::Mean => "Mean",
        Metric::P50 => "P50",
        Metric::P95 => "P95",
        Metric::P99 => "P99",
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

    fn filter_menu<T: Copy + PartialEq + 'static>(
        cx: &Context<Self>,
        id: &'static str,
        hint: &'static str,
        selected: T,
        choices: &'static [T],
        label: fn(T) -> SharedString,
        change: fn(&mut Self, T, &mut Context<Self>),
    ) -> impl IntoElement + use<T> {
        let panel = cx.weak_entity();
        let current = label(selected);
        Button::new(id)
            .rounded(crate::style::BUTTON_RADIUS)
            .ghost()
            .xsmall()
            .label(current.clone())
            .tooltip(hint)
            .accessibility_label(format!("{hint} · {current}"))
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
                for &value in choices {
                    let panel = panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label(value))
                            .checked(value == selected)
                            .on_click(move |_, _, cx| {
                                let _ = panel.update(cx, |this, cx| change(this, value, cx));
                            }),
                    );
                }
                menu
            })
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
                ws.active_time_range.is_some() && ws.scoped_analysis.is_none(),
            )
        };
        self.filters.unit = ws.prefs.time_unit;
        let scope = if diff {
            ws.pair.scope.map(|r| r[0])
        } else {
            ws.active_time_range
        };
        let filters = self.filters.clone();
        let range_label = if !diff && ws.scope_uncovered() {
            Some(t!("ui.sources.no_coverage").to_owned())
        } else {
            scope.map(|(lo, hi)| {
                tf!(
                    "ui.summary.range_x",
                    v = format_duration((hi - lo) as f64, filters.unit)
                )
            })
        };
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
        let theme = cx.theme();
        let domain = filters.domain;
        let status = filters.status;
        let compact = width < 800. || (diff && scope.is_some() && width < 920.);
        let mut controls = div()
            .id("marker-filters")
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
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
                            .bg(theme.popover)
                            .border_color(theme.input),
                    ),
            )
            .child(Self::filter_menu(
                cx,
                "domain",
                t!("ui.summary.filter_by_domain"),
                domain,
                &[
                    None,
                    Some(TrackDomain::Gpu),
                    Some(TrackDomain::Cpu),
                    Some(TrackDomain::Other),
                ],
                |d| tr(d.map_or("All domains", TrackDomain::label)).into(),
                |this, value, cx| {
                    if this.diff {
                        this.filters.domain = value;
                        cx.notify();
                    } else {
                        let _ = this
                            .workspace
                            .update(cx, |ws, cx| ws.set_domain_filter(value, cx));
                    }
                },
            ));
        if diff {
            if compact {
                controls = controls.child(Self::filter_menu(
                    cx,
                    "metric",
                    t!("ui.summary.metric"),
                    filters.metric,
                    METRICS,
                    |metric| tr(metric_name(metric)).into(),
                    |this, metric, cx| {
                        let _ = this
                            .workspace
                            .update(cx, |ws, cx| ws.set_pair_metric(metric, cx));
                    },
                ));
            } else {
                for &metric in METRICS {
                    let ws = self.workspace.clone();
                    controls = controls.child(
                        Button::new(metric_name(metric))
                            .rounded(crate::style::BUTTON_RADIUS)
                            .xsmall()
                            .ghost()
                            .toggled(metric == filters.metric)
                            .when(metric == filters.metric, |s| {
                                s.bg(theme.popover).text_color(theme.foreground)
                            })
                            .label(tr(metric_name(metric)))
                            .on_click(move |_, _, cx| {
                                let _ = ws.update(cx, |ws, cx| ws.set_pair_metric(metric, cx));
                            }),
                    );
                }
            }
            controls = controls
                .child(Self::filter_menu(
                    cx,
                    "status",
                    t!("ui.summary.filter_by_change_status"),
                    status,
                    &[
                        None,
                        Some(Status::Regression),
                        Some(Status::Improvement),
                        Some(Status::Added),
                        Some(Status::Removed),
                        Some(Status::Stable),
                        Some(Status::Unavailable),
                    ],
                    |s| {
                        s.map_or(t!("ui.summary.all_changes"), crate::session::status_label)
                            .into()
                    },
                    |this, value, cx| {
                        this.filters.status = value;
                        cx.notify();
                    },
                ))
                .child(Self::filter_menu(
                    cx,
                    "threshold",
                    t!("ui.summary.noise_threshold"),
                    filters.threshold,
                    &[0., 1., 5., 10.],
                    |value| format!("±{value}%").into(),
                    |this, value, cx| {
                        let _ = this.workspace.update(cx, |ws, cx| {
                            ws.pair.threshold = value;
                            ws.notify_compare(cx);
                        });
                    },
                ));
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
        let columns_label = if filters.expanded {
            t!("ui.summary.fewer_columns")
        } else {
            t!("ui.summary.columns")
        };
        // Keep actions reachable even in a custom split too narrow for every filter.
        let toolbar = div()
            .id("marker-controls")
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.))
            .flex_shrink_0()
            .px_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .text_xs()
            .child(controls)
            .when_some(range_label, |s, label| {
                s.child(
                    Button::new("clear-scope")
                        .xsmall()
                        .tooltip(format!("{} · {label}", t!("ui.summary.clear_range")))
                        .accessibility_label(format!("{} · {label}", t!("ui.summary.clear_range")))
                        .when(width < 640., |b| {
                            b.icon(IconName::X).size(crate::style::CONTROL).p_0()
                        })
                        .when(width >= 640., |b| b.label(label))
                        .on_click(move |_, _, cx| {
                            let _ = ws.update(cx, |ws, cx| {
                                if diff {
                                    ws.compare_selection(cx)
                                } else {
                                    ws.clear_time_range(cx)
                                }
                            });
                        }),
                )
            })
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
                    .accessibility_label(columns_label)
                    .when(compact, |b| {
                        b.icon(IconName::Columns3)
                            .size(crate::style::CONTROL)
                            .tooltip(columns_label)
                            .toggled(filters.expanded)
                    })
                    .when(!compact, |b| b.label(columns_label))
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
                    .accessibility_label(t!("ui.summary.copy"))
                    .when(compact, |b| {
                        b.icon(IconName::Copy).size(crate::style::CONTROL)
                    })
                    .when(!compact, |b| b.label(t!("ui.summary.copy")))
                    .disabled(table.read(cx).selected_row().is_none())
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
            .child(toolbar)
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
