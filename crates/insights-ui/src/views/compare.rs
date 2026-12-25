//! Synchronized timeline pair and the independently dockable comparison inspector.
use crate::{
    palette::{domain_ink, status_ink},
    session::{format_count, format_duration},
    style::{self, panel_label},
    workspace::Workspace,
};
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
use insights_i18n::tr;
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
        let theme = crate::style::ChromeStyle::panel_theme(cx.theme());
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
                tr("Open trace…").into()
            };
            let title = [tr("Base"), tr("Head")][side];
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
                            theme.cyan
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
                        .child(tr("Compare captures")),
                )
                .child(div().text_color(theme.muted_foreground).child(tr(
                    "Choose two traces to compare markers by domain and full path.",
                )))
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
            tr("Locating…")
        } else if pair.locked {
            tr("Manual · locked")
        } else if pair.anchors.is_some() {
            tr("Marker start")
        } else {
            tr("Independent")
        };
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
                tr("Swap Base and Head"),
                true,
                Workspace::swap_comparison,
            ))
            .child(open(1))
            .child(div().flex_1())
            .when(!compact, |el| {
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
                    tr("Linked")
                } else {
                    tr("Link")
                },
                tr("Link pan, zoom, cursor and measurements"),
                pair.anchors.is_some(),
                Workspace::toggle_link,
            ))
            .child(control(
                "anchor-base",
                if pair.pending[0].is_some() {
                    tr("Base ✓")
                } else {
                    tr("Set Base")
                },
                tr("Use the selected Base slice start as time zero"),
                pair.instances[0].is_some(),
                |ws, cx| ws.set_anchor(0, cx),
            ))
            .child(control(
                "anchor-head",
                if pair.pending[1].is_some() {
                    tr("Head ✓")
                } else {
                    tr("Set Head")
                },
                tr("Use the selected Head slice start as time zero"),
                pair.instances[1].is_some(),
                |ws, cx| ws.set_anchor(1, cx),
            ))
            .child(control(
                "auto-align",
                tr("Auto"),
                tr("Return to alignment by representative marker"),
                true,
                Workspace::reset_alignment,
            ))
            .child(control(
                "scope",
                if pair.scope.is_some() {
                    tr("Full captures")
                } else if compact {
                    tr("Use range")
                } else {
                    tr("Compare selection")
                },
                tr("Shift-drag to measure, then compare the shared part of that range"),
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
        let theme = crate::style::ChromeStyle::panel_theme(cx.theme());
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
            style::property_row(&theme, label, Some(px(59.)))
                .border_b_1()
                .border_color(theme.table_row_border)
                .children(values.map(|s| style::value_cell(&theme, s)))
        };
        if let Some(head) = &ws.comparison {
            let align = self.workspace.clone();
            let slowest = style::button("align-worst-frame")
                .secondary()
                .label(tr("Align slowest"))
                .disabled(head.session.frames.is_empty() || ws.base.session.frames.is_empty())
                .tooltip(tr(
                    "Align each capture at the start of its own slowest frame after warm-up",
                ))
                .on_click(move |_, _, cx| {
                    let _ = align.update(cx, |ws, cx| ws.align_slowest_frame(cx));
                });
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(panel_label(&theme, tr("Comparison")))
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
                    .child(line(tr("Capture"), [tr("Base").into(), tr("Head").into()]))
                    .child(line(
                        tr("Frames"),
                        stats.map(|s| format_count(s.frame_count as u64)),
                    ))
                    .child(line(
                        "P95",
                        stats.map(|s| format((s.frame_count > 0).then_some(s.p95_ns as f64))),
                    ));
            }
        }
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
                                [tr("Base"), tr("Head")][i],
                                slot.label()
                            )),
                    )
                    .child(ws.evidence_panel(&self.workspace, Some(i), &theme, cx));
            }
            items
        };
        let Some(row) = pair.row() else {
            return body
                .child(
                    div()
                        .py_1()
                        .text_color(theme.muted_foreground)
                        .child(tr("Select a marker to inspect both captures.")),
                )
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
                    .text_color(domain_ink(&theme, row.domain))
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
                        &theme,
                        crate::session::status_label(change.status),
                        status_ink(&theme, change.status),
                    ))
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(status_ink(&theme, change.status))
                            .child(pct),
                    ),
            )
            .child(evidence())
            .child(
                div()
                    .pt_2()
                    .child(line(tr("Timing"), [tr("Base").into(), tr("Head").into()])),
            );
        for (label, metric) in [
            (tr("Mean"), Metric::Mean),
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
        let durations = pair
            .instances
            .each_ref()
            .map(|s| format(s.as_ref().map(|s| s.dur_ns as f64)));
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
            tr("Statistics use clipped durations. Instances show full durations.")
        } else {
            tr(
                "Row selection finds the closest duration on each side. Frame numbers are local to each capture.",
            )
        };
        body = body
            .child(line(tr("Calls"), calls))
            .child(
                div()
                    .pt_3()
                    .pb_1()
                    .child(panel_label(&theme, tr("Instances"))),
            )
            .child(line(tr("Duration"), durations))
            .child(line(tr("Frame"), frame_ids))
            .child(line(tr("Offset"), offsets))
            .child(
                div()
                    .mt_2()
                    .text_size(style::DETAIL)
                    .text_color(theme.muted_foreground)
                    .child(note),
            );
        body.into_any_element()
    }
}
