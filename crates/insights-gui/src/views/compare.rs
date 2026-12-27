//! Synchronized timeline pair and the independently dockable comparison inspector.
use crate::{
    palette::{domain_ink, status_ink},
    panels::inspector::{annotations_section, instance_section},
    session::{format_count, format_duration},
    style::{self, panel_label},
    workspace::{TimelineTarget, Workspace},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    scroll::ScrollableElement,
    theme::ActiveTheme,
};
use gpui_kit::{
    App, Context, FocusHandle, Focusable, IntoElement, Render, WeakEntity, Window, div, prelude::*,
    px,
};
use insights_i18n::{t, tr};
use insights_model::SourceFormat;
use insights_query::comparison::Metric;

pub(crate) struct ComparePage {
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
}

impl ComparePage {
    pub fn new(workspace: WeakEntity<Workspace>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            focus: cx.focus_handle(),
        }
    }
}
impl Focusable for ComparePage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ComparePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let ws = workspace.read(cx);
        let theme = cx.theme();
        let pair = &ws.pair;
        let ready = ws.has_loaded_session && ws.comparison.is_some();
        let width = ws.panel_width("comparison", window, cx);
        let compact = width < 870.;
        let mut content = div()
            .id("dual-timeline")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .track_focus(&self.focus)
            .bg(theme.background)
            .text_xs()
            .text_color(theme.foreground);
        let open = |side: usize| {
            let workspace = self.workspace.clone();
            let slot = ws.slot(Some(side));
            let loaded = if side == 0 {
                ws.has_loaded_session
            } else {
                ws.comparison.is_some()
            };
            let name = if loaded {
                slot.label()
            } else {
                t!("ui.common.open_trace").into()
            };
            let title = [t!("ui.common.base"), t!("ui.common.head")][side];
            div()
                .id(("open-slot", side))
                .flex()
                .gap_1p5()
                .items_center()
                .min_w_0()
                .max_w(px(if compact { 116. } else { 242. }))
                .flex_shrink_0()
                .cursor_pointer()
                .px_1p5()
                .py_1()
                .rounded(theme.radius)
                .hover(|s| s.bg(theme.accent))
                .child(
                    div()
                        .text_color(if side == 0 {
                            theme.muted_foreground
                        } else {
                            theme.primary
                        })
                        .child(title),
                )
                .when(width >= 570. || !ready, |el| {
                    el.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(name),
                    )
                })
                .on_click(move |_, window, cx| {
                    let _ = workspace.update(cx, |ws, cx| {
                        if side == 0 {
                            ws.open_compare_base(window, cx)
                        } else {
                            ws.open_trace(true, window, cx)
                        }
                    });
                })
        };
        if !ready {
            return content
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(t!("ui.common.compare_captures")),
                )
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(t!("ui.compare.choose_two_traces_to_compare_markers")),
                )
                .child(div().flex().gap_3().child(open(0)).child(open(1)))
                .into_any_element();
        }
        let control = |id: &'static str,
                       label: &'static str,
                       tip: &'static str,
                       enabled: bool,
                       action: fn(&mut Workspace, &mut Context<Workspace>)| {
            let workspace = self.workspace.clone();
            Button::new(id)
                .rounded(style::BUTTON_RADIUS)
                .ghost()
                .xsmall()
                .label(label)
                .tooltip(tip)
                .disabled(!enabled)
                .on_click(move |_, _, cx| {
                    let _ = workspace.update(cx, action);
                })
        };
        let reference = if pair.locating {
            t!("ui.compare.locating")
        } else if pair.locked {
            t!("ui.compare.manual_locked")
        } else if pair.anchors.is_some() {
            t!("ui.compare.marker_start")
        } else {
            t!("ui.compare.independent")
        };
        let show_pin = pair.locked && !pair.locating && pair.pending == [None; 2];
        let toolbar = div()
            .id("compare-controls")
            .h(px(30.))
            .px_1p5()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(open(0))
            .child(control(
                "swap",
                "⇄",
                t!("ui.common.swap_base_and_head"),
                true,
                Workspace::swap_comparison,
            ))
            .child(open(1))
            .child(div().flex_1())
            .when(show_pin, |el| {
                let workspace = self.workspace.clone();
                el.child(
                    Button::new("pair-reference")
                        .xsmall()
                        .ghost()
                        .compact()
                        .icon(IconName::Pin)
                        .when(!compact, |b| b.label(reference))
                        .tooltip(t!("ui.sources.show_reference"))
                        .on_click(move |_, _, cx| {
                            let _ = workspace.update(cx, |ws, cx| ws.show_pair_reference(cx));
                        }),
                )
            })
            .when(!compact && !show_pin, |el| {
                el.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .mr_1()
                        .whitespace_nowrap()
                        .child(reference),
                )
            })
            .child(control(
                "toggle-link",
                if pair.linked {
                    t!("ui.compare.linked")
                } else {
                    t!("ui.compare.link")
                },
                t!("ui.compare.link_pan_zoom_cursor_and"),
                pair.anchors.is_some(),
                Workspace::toggle_link,
            ))
            .child(control(
                "anchor-base",
                if pair.pending[0].is_some() {
                    t!("ui.compare.base_checked")
                } else {
                    t!("ui.compare.set_base")
                },
                t!("ui.compare.use_the_selected_base_slice_start_as"),
                pair.instances[0].is_some(),
                |ws, cx| ws.set_anchor(0, cx),
            ))
            .child(control(
                "anchor-head",
                if pair.pending[1].is_some() {
                    t!("ui.compare.head_checked")
                } else {
                    t!("ui.compare.set_head")
                },
                t!("ui.compare.use_the_selected_head_slice_start_as"),
                pair.instances[1].is_some(),
                |ws, cx| ws.set_anchor(1, cx),
            ))
            .child(control(
                "auto-align",
                t!("ui.common.auto"),
                t!("ui.compare.return_to_alignment_by"),
                true,
                Workspace::reset_alignment,
            ))
            .child(control(
                "scope",
                if pair.scope.is_some() {
                    t!("ui.compare.full_captures")
                } else if compact {
                    t!("ui.compare.use_range")
                } else {
                    t!("ui.compare.compare_selection")
                },
                t!("ui.compare.shift_drag_to_measure_then_compare"),
                pair.anchors.is_some() || pair.scope.is_some(),
                Workspace::compare_selection,
            ));
        content = content.child(toolbar);
        for (i, timeline) in pair.timelines.iter().enumerate() {
            content = content.child(
                div()
                    .id(("compare-side", i))
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(i == 1, |s| {
                        s.border_t_1()
                            .border_color(theme.muted_foreground.opacity(0.5))
                    })
                    .child(timeline.clone()),
            );
        }
        content.into_any_element()
    }
}

pub(crate) struct CompareInspector {
    workspace: WeakEntity<Workspace>,
}
impl CompareInspector {
    pub fn new(workspace: WeakEntity<Workspace>, _: &mut Context<Self>) -> Self {
        Self { workspace }
    }
}

impl Render for CompareInspector {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let ws = workspace.read(cx);
        let theme = cx.theme();
        let unit = ws.prefs.time_unit;
        let pair = &ws.pair;
        let format = |v: Option<f64>| v.map_or_else(|| "—".into(), |v| format_duration(v, unit));
        let mut body = div()
            .id("pair-inspector")
            .size_full()
            .overflow_y_scrollbar()
            .p(style::INSET)
            .text_xs()
            .bg(theme.sidebar)
            .text_color(theme.foreground);
        let line = |label: &'static str, values: [String; 2]| {
            style::property_row(theme, label, Some(px(59.)))
                .border_b_1()
                .border_color(theme.table_row_border)
                .children(values.map(|s| style::value_cell(theme, s)))
        };
        if let Some(head) = &ws.comparison {
            let align = self.workspace.clone();
            let slowest = style::button("align-worst-frame")
                .secondary()
                .label(t!("ui.compare.align_slowest"))
                .disabled(head.session.frames.is_empty() || ws.base.session.frames.is_empty())
                .tooltip(t!("ui.compare.align_each_capture_at_the_start_of"))
                .on_click(move |_, _, cx| {
                    let _ = align.update(cx, |ws, cx| ws.align_slowest_frame(cx));
                });
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(panel_label(theme, t!("ui.common.comparison")))
                    .child(slowest)
                    .mb_1(),
            );
            for note in &pair.warnings {
                body = body.child(
                    div()
                        .py_1()
                        .text_color(theme.warning)
                        .child(tr(note).to_owned()),
                );
            }
            if pair.row().is_none() && pair.scope.is_none() {
                let stats = [&ws.base.frame_stats, &head.frame_stats];
                body = body
                    .child(line(
                        t!("ui.compare.capture"),
                        [t!("ui.common.base").into(), t!("ui.common.head").into()],
                    ))
                    .child(line(
                        t!("ui.common.frames"),
                        stats.map(|s| format_count(s.frame_count as u64)),
                    ))
                    .child(line(
                        "P95",
                        stats.map(|s| format((s.frame_count > 0).then_some(s.p95_ns as f64))),
                    ));
            }
        }
        // Reuse the event inspector on the active side. A sampled stack has
        // no regression row, but it still has a local time and a call site.
        let side = pair.active;
        let session = &ws.slot(Some(side)).session;
        let event = pair.instances[side]
            .as_ref()
            .filter(|_| session.source_format == SourceFormat::Jfr)
            .map(|slice| {
                let origin = ws.timeline_origin(TimelineTarget::Compare(side));
                let overlap = pair
                    .scope
                    .and_then(|range| slice.clipped_duration(range[side]));
                let annotations = annotations_section(
                    theme,
                    session,
                    slice,
                    unit,
                    &self.workspace,
                    &ws.search_query,
                );
                div()
                    .flex()
                    .flex_col()
                    .gap(style::GROUP_GAP)
                    .pt_2()
                    .child(div().text_color(theme.primary).child(format!(
                        "{} · {}",
                        [t!("ui.common.base"), t!("ui.common.head")][side],
                        slice.name
                    )))
                    .child(instance_section(
                        theme, slice, None, session, origin, overlap, unit,
                    ))
                    .when_some(annotations, |el, card| el.child(card))
            });
        let evidence = || {
            let mut items = div().flex().flex_col().gap_2();
            for i in 0..2 {
                if (i == 1 && ws.comparison.is_none()) || (i == 0 && !ws.has_loaded_session) {
                    continue;
                }
                let slot = ws.slot(Some(i));
                items = items
                    .child(
                        div()
                            .pt_2()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{}  ·  {}",
                                [t!("ui.common.base"), t!("ui.common.head")][i],
                                slot.label()
                            )),
                    )
                    .when_some(
                        pair.instances[i].as_ref().filter(|s| s.sample && i != side),
                        |el, s| {
                            el.child(div().text_color(theme.primary).child(format!(
                                "{} · {}",
                                t!("ui.sources.sample"),
                                s.name
                            )))
                        },
                    )
                    .child(ws.evidence_panel(&self.workspace, Some(i), theme, cx));
            }
            items
        };
        let Some(row) = pair.row() else {
            return body
                .child(event.unwrap_or_else(|| {
                    div()
                        .py_1()
                        .text_color(theme.muted_foreground)
                        .child(t!("ui.compare.select_a_marker_to_inspect_both"))
                }))
                .child(evidence())
                .into_any_element();
        };
        let stats = [row.base, row.head];
        let change = row.change(pair.metric, pair.threshold);
        let pct = change
            .percent
            .map_or_else(|| "—".into(), |n| format!("{n:+.2}%"));
        body = body
            .child(
                div()
                    .text_color(domain_ink(theme, row.domain))
                    .child(format!(
                        "{}  /  {}",
                        tr(row.domain.label()),
                        row.path.join(" / ")
                    )),
            )
            .child(
                div()
                    .h(style::ROW)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(style::badge(
                        theme,
                        crate::session::status_label(change.status),
                        status_ink(theme, change.status),
                    ))
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(status_ink(theme, change.status))
                            .child(pct),
                    ),
            )
            .child(div().pt_2().child(line(
                t!("ui.compare.timing"),
                [t!("ui.common.base").into(), t!("ui.common.head").into()],
            )));
        for (label, metric) in [
            (t!("ui.compare.mean"), Metric::Mean),
            ("P50", Metric::P50),
            ("P95", Metric::P95),
            ("P99", Metric::P99),
        ] {
            body = body.child(line(
                label,
                stats.map(|s| format(s.map(|s| metric.value(s)))),
            ));
        }
        let calls = stats.map(|s| s.map_or_else(|| "—".into(), |s| format_count(s.call_count)));
        let durations = pair.instances.each_ref().map(|s| match s {
            Some(s) if s.sample => t!("ui.sources.sample").to_owned(),
            _ => format(s.as_ref().map(|s| s.dur_ns as f64)),
        });
        let frame_ids = std::array::from_fn(|i| {
            ws.debug_context(Some(i), cx)
                .location
                .frame_id
                .map_or_else(|| "—".into(), |n| format!("#{n}"))
        });
        let offsets = std::array::from_fn(|i| {
            let start = ws.slot(Some(i)).session.start_ns;
            format(
                pair.instances[i]
                    .as_ref()
                    .map(|s| s.start_ns.saturating_sub(start) as f64),
            )
        });
        let note = if pair.scope.is_some() {
            t!("ui.compare.statistics_use_clipped_durations")
        } else {
            t!("ui.compare.row_selection_finds_the_closest")
        };
        body = body
            .child(line(t!("ui.common.calls"), calls))
            .child(
                div()
                    .pt_3()
                    .pb_1()
                    .child(panel_label(theme, t!("ui.compare.instances"))),
            )
            .child(line(t!("common.duration"), durations))
            .child(line(t!("common.frame"), frame_ids))
            .child(line(t!("ui.compare.offset"), offsets))
            .child(
                div()
                    .mt_2()
                    .text_size(style::DETAIL)
                    .text_color(theme.muted_foreground)
                    .child(note),
            );
        body.when_some(event, |el, details| el.child(details))
            .child(evidence())
            .into_any_element()
    }
}
