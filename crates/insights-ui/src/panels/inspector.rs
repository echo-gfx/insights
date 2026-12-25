//! Right resizable Inspector pane: shows selected slice instance + marker
//! aggregates when a slice/marker is active, or Session Overview (frame budget
//! KPI, trace info, device details, and linked captures) when empty.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::theme::{ActiveTheme, Theme};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::{
    App, Context, FocusHandle, Focusable, FontWeight, IntoElement, Render, WeakEntity, Window, div,
    prelude::*, px,
};
use insights_i18n::{t, tf, tr};
use insights_ir::{AnnotationValue, FlowKind, TraceSession};
use insights_query::{GpuBubbleReport, MarkerSummary, flows_for_slice};

use crate::session::{format_count, format_duration};
use crate::theme::TimeUnit;
use crate::workspace::{SelectedSlice, Workspace};

use crate::style::{self, badge, kv_group, kv_row, panel_label, section};

pub(crate) struct InspectorPanel {
    workspace: WeakEntity<Workspace>,
    analysis: Option<(
        std::sync::Weak<TraceSession>,
        u64,
        insights_query::analysis::Analysis,
    )>,
    analyzing: bool,
    focus: FocusHandle,
}

impl InspectorPanel {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            analysis: None,
            analyzing: false,
            focus: cx.focus_handle(),
        }
    }
}

impl Focusable for InspectorPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for InspectorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = crate::style::ChromeStyle::panel_theme(cx.theme());
        let Ok((
            session,
            frame_stats,
            gpu_bubbles,
            selection,
            selected_slice,
            markers,
            linked_section,
            time_unit,
            target_fps,
            budget_ns,
        )) = self.workspace.read_with(cx, |ws, _| {
            (
                ws.base.session.clone(),
                ws.base.frame_stats.clone(),
                ws.base.gpu_bubbles.clone(),
                ws.selection.clone(),
                ws.selected_slice.clone(),
                ws.active_markers(),
                ws.evidence_panel(&self.workspace, None, &theme, cx),
                ws.prefs.time_unit,
                ws.prefs.target_fps,
                ws.prefs.frame_budget_ns(),
            )
        })
        else {
            return div().into_any_element();
        };

        let selected_marker = selection.as_ref().and_then(|path| {
            markers
                .iter()
                .find(|marker| marker.domain == path.domain && marker.path == path.path)
        });
        let has_selection = selected_marker.is_some() || selected_slice.is_some();
        let device = &session.device;
        let device_sub = match (device.backend.as_deref(), device.vendor.as_deref()) {
            (Some(b), Some(v)) => format!("{b} · {v}"),
            (Some(b), None) => b.to_owned(),
            (None, Some(v)) => v.to_owned(),
            (None, None) => t!("ui.inspector.unknown").to_owned(),
        };
        let device_details = kv_group(
            &theme,
            vec![
                kv_row(
                    &theme,
                    "GPU",
                    device
                        .name
                        .clone()
                        .unwrap_or_else(|| t!("ui.inspector.unknown").to_owned()),
                    None,
                    false,
                )
                .into_any_element(),
                kv_row(&theme, t!("ui.inspector.backend"), device_sub, None, true)
                    .into_any_element(),
            ],
        );

        let ws_clear = self.workspace.clone();
        let header = div()
            .h(style::CONTROL)
            .flex_shrink_0()
            .px(style::INSET)
            .flex()
            .items_center()
            .justify_between()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(panel_label(&theme, t!("ui.inspector.selected_marker")))
            .when(has_selection, |this| {
                this.child(
                    Button::new("inspector-clear-selection")
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .tooltip(t!("ui.inspector.clear_selection_esc"))
                        .on_click(move |_, _, cx| {
                            let _ = ws_clear.update(cx, |ws, cx| ws.clear_selection(cx));
                        }),
                )
            });

        let body = if has_selection {
            let world_start = session.start_ns;
            let focus_ws = self.workspace.clone();
            let focus_slice = selected_slice.clone();
            let focus_path = selected_marker
                .map(|m| m.path.clone())
                .or_else(|| selected_slice.as_ref().map(|s| s.marker_path.clone()));
            let title_leaf = selected_slice
                .as_ref()
                .map(|s| s.name.clone())
                .or_else(|| selected_marker.and_then(|m| m.path.last().cloned()))
                .unwrap_or_else(|| "—".to_owned());
            let breadcrumb = selected_marker
                .map(|m| m.path.join(" / "))
                .or_else(|| selected_slice.as_ref().map(|s| s.marker_path.join(" / ")))
                .unwrap_or_default();

            let annotations_card = selected_slice
                .as_ref()
                .and_then(|slice| annotations_section(&theme, &session, slice));
            let flows_card = selected_slice.as_ref().and_then(|slice| {
                flows_section(&theme, &session, slice, time_unit, &self.workspace)
            });

            div()
                .flex()
                .flex_col()
                .gap(style::GROUP_GAP)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when(!breadcrumb.is_empty() && breadcrumb != title_leaf, |el| {
                            el.child(
                                div()
                                    .text_size(style::DETAIL)
                                    .text_color(theme.muted_foreground)
                                    .child(breadcrumb),
                            )
                        })
                        .child(
                            div()
                                .text_size(style::TEXT)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(title_leaf),
                        )
                        .when_some(focus_path, |this, path| {
                            let label = if focus_slice.is_some() {
                                t!("ui.inspector.focus_instance")
                            } else {
                                t!("ui.inspector.focus_slowest")
                            };
                            this.child(
                                div().child(
                                    style::button("inspector-focus-btn")
                                        .secondary()
                                        .icon(IconName::Maximize2)
                                        .label(label)
                                        .on_click(move |_, _, cx| {
                                            let _ = focus_ws.update(cx, |ws, cx| {
                                                if let Some(ref s) = focus_slice {
                                                    ws.panels.timeline.update(cx, |panel, cx| {
                                                        panel.focus_range(
                                                            s.start_ns,
                                                            s.end_ns(),
                                                            cx,
                                                        )
                                                    });
                                                } else {
                                                    if let Some(key) = &ws.selection {
                                                        ws.focus_marker(
                                                            key.domain,
                                                            path.clone(),
                                                            cx,
                                                        );
                                                    }
                                                }
                                            });
                                        }),
                                ),
                            )
                        }),
                )
                .when_some(selected_slice, |this, slice| {
                    this.child(instance_section(
                        &theme,
                        &slice,
                        selected_marker,
                        world_start,
                        time_unit,
                    ))
                })
                .child(section(&theme, t!("ui.inspector.debug_context")).child(linked_section))
                .when_some(annotations_card, |this, card| this.child(card))
                .when_some(flows_card, |this, card| this.child(card))
                .when_some(selected_marker, |this, marker| {
                    this.child(marker_summary_section(
                        &theme,
                        marker,
                        frame_stats.frame_count,
                        time_unit,
                    ))
                })
                .into_any_element()
        } else {
            let over_budget = frame_stats.over_budget_count(budget_ns);
            let budget_status = if frame_stats.frame_count == 0 {
                badge(&theme, t!("ui.inspector.no_frames"), theme.muted_foreground)
            } else if over_budget == 0 {
                badge(&theme, t!("ui.inspector.on_budget"), theme.success)
            } else {
                badge(
                    &theme,
                    tf!("ui.inspector.over_budget", over_budget = over_budget),
                    theme.warning,
                )
            };
            let frame_budget = section(&theme, t!("ui.inspector.frame_budget"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .flex_wrap()
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap_1()
                                .child(
                                    div()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_size(px(18.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(if frame_stats.frame_count > 0 {
                                            format!("{:.1}", frame_stats.avg_fps)
                                        } else {
                                            "—".to_owned()
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(style::DETAIL)
                                        .text_color(theme.muted_foreground)
                                        .child(t!("ui.inspector.avg_fps")),
                                ),
                        )
                        .child(budget_status),
                )
                .child(kv_row(
                    &theme,
                    tf!("ui.inspector.target_fps", target_fps = target_fps),
                    format!("{:.2} ms", budget_ns as f64 / 1e6),
                    None,
                    true,
                ))
                .when(frame_stats.frame_count > 0, |el| {
                    let pairs = [
                        [
                            (t!("ui.inspector.avg"), frame_stats.avg_ns),
                            ("P50", frame_stats.p50_ns as f64),
                        ],
                        [
                            ("P95", frame_stats.p95_ns as f64),
                            ("P99", frame_stats.p99_ns as f64),
                        ],
                        [
                            (t!("ui.inspector.min"), frame_stats.min_ns as f64),
                            (t!("ui.inspector.max"), frame_stats.max_ns as f64),
                        ],
                    ];
                    el.child(style::rule(&theme))
                        .child(div().children(pairs.map(|pair| {
                            div().flex().gap_3().children(pair.map(|(label, value)| {
                                div().flex_1().min_w_0().child(kv_row(
                                    &theme,
                                    label,
                                    format_duration(value, time_unit),
                                    None,
                                    true,
                                ))
                            }))
                        })))
                });

            let slowest_section = (!frame_stats.slowest_frames.is_empty()).then(|| {
                let rows = frame_stats
                    .slowest_frames
                    .iter()
                    .take(4)
                    .enumerate()
                    .map(|(idx, frame)| {
                        let start_ns = frame.start_ns;
                        let end_ns = frame.end_ns;
                        let dur_color = if frame.duration_ns > budget_ns.saturating_mul(2) {
                            theme.danger
                        } else if frame.duration_ns > budget_ns {
                            theme.warning
                        } else {
                            theme.foreground
                        };
                        let ws_jump = self.workspace.clone();
                        div()
                            .id(format!("inspector-slow-frame-{idx}"))
                            .w_full()
                            .h(style::CONTROL)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .cursor_pointer()
                            .when(
                                idx < 3 && idx + 1 < frame_stats.slowest_frames.len(),
                                |this| this.border_b_1().border_color(theme.table_row_border),
                            )
                            .hover(|style| style.bg(theme.accent))
                            .on_click(move |_, _, cx| {
                                let _ = ws_jump.update(cx, |ws, cx| {
                                    ws.focus_debug_frame(None, (start_ns, end_ns), cx);
                                });
                            })
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(tf!("ui.inspector.frame_num", v = frame.frame_number)),
                            )
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .text_color(dur_color)
                                    .child(format_duration(frame.duration_ns as f64, time_unit)),
                            )
                            .into_any_element()
                    })
                    .collect::<Vec<_>>();
                kv_group(&theme, rows)
            });

            let gpu_bubbles_card = gpu_bubbles_overview_section(
                &theme,
                &gpu_bubbles.report,
                time_unit,
                &self.workspace,
            );

            div()
                .flex()
                .flex_col()
                .gap(style::GROUP_GAP)
                .child(section(&theme, t!("ui.inspector.debug_context")).child(linked_section))
                .child(frame_budget)
                .child(self.frame_evidence(&session, budget_ns, time_unit, cx))
                .when_some(gpu_bubbles_card, |this, card| this.child(card))
                .when_some(slowest_section, |this, card| {
                    this.child(section(&theme, t!("ui.inspector.slowest_frames")).child(card))
                })
                .child(section(&theme, t!("ui.inspector.device")).child(device_details))
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .when(has_selection, |el| el.child(header))
            .child(
                div()
                    .id("inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p(style::INSET)
                    .child(body),
            )
            .into_any_element()
    }
}

fn instance_section(
    theme: &Theme,
    slice: &SelectedSlice,
    marker: Option<&MarkerSummary>,
    world_start: u64,
    time_unit: TimeUnit,
) -> impl IntoElement {
    let vs_mean = marker.and_then(|m| {
        if m.stats.mean_ns <= 0.0 {
            return None;
        }
        let pct = (slice.dur_ns as f64 - m.stats.mean_ns) / m.stats.mean_ns * 100.0;
        let color = if pct > 5.0 {
            theme.warning
        } else if pct < -5.0 {
            theme.success
        } else {
            theme.muted_foreground
        };
        Some((format!("{pct:+.1}%"), color))
    });
    let mut rows = vec![
        kv_row(
            theme,
            t!("ui.common.track"),
            slice.track_name.clone(),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.inspector.depth"),
            slice.depth.to_string(),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.inspector.start"),
            format_duration(slice.start_ns.saturating_sub(world_start) as f64, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.inspector.end"),
            format_duration(slice.end_ns().saturating_sub(world_start) as f64, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("common.duration"),
            format_duration(slice.dur_ns as f64, time_unit),
            Some(theme.cyan),
            vs_mean.is_none(),
        )
        .into_any_element(),
    ];
    if let Some((text, color)) = vs_mean {
        rows.push(
            kv_row(theme, t!("ui.inspector.vs_mean"), text, Some(color), true).into_any_element(),
        );
    }
    section(theme, t!("ui.inspector.this_instance")).child(kv_group(theme, rows))
}

fn marker_summary_section(
    theme: &Theme,
    marker: &MarkerSummary,
    frame_count: usize,
    time_unit: TimeUnit,
) -> impl IntoElement {
    let stats = marker.stats;
    let inclusive = marker.inclusive_time_ns.max(1) as f64;
    let self_pct = (marker.self_time_ns as f64 / inclusive * 100.0).clamp(0.0, 100.0);
    let self_mean = marker.self_time_ns as f64 / stats.call_count.max(1) as f64;
    let children_total = marker.inclusive_time_ns.saturating_sub(marker.self_time_ns);
    let mut rows = vec![
        kv_row(
            theme,
            t!("ui.inspector.domain"),
            tr(marker.domain.label()),
            Some(match marker.domain {
                insights_ir::TrackDomain::Gpu => theme.cyan,
                insights_ir::TrackDomain::Cpu => theme.blue,
                insights_ir::TrackDomain::Other => theme.muted_foreground,
            }),
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.common.calls"),
            format_count(stats.call_count),
            None,
            false,
        )
        .into_any_element(),
    ];
    if frame_count > 0 {
        rows.push(
            kv_row(
                theme,
                t!("ui.inspector.avg_frame"),
                format_duration(
                    marker.inclusive_time_ns as f64 / frame_count as f64,
                    time_unit,
                ),
                Some(theme.cyan),
                false,
            )
            .into_any_element(),
        );
    }
    rows.extend([
        kv_row(
            theme,
            t!("ui.common.self_mean"),
            format_duration(self_mean, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.common.incl_mean"),
            format_duration(stats.mean_ns, time_unit),
            Some(theme.foreground),
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.inspector.min"),
            format_duration(stats.min_ns as f64, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.inspector.max"),
            format_duration(stats.max_ns as f64, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            "P50",
            format_duration(stats.p50_ns as f64, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            "P95",
            format_duration(stats.p95_ns as f64, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            "P99",
            format_duration(stats.p99_ns as f64, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.common.self_total"),
            format_duration(marker.self_time_ns as f64, time_unit),
            None,
            false,
        )
        .into_any_element(),
        kv_row(
            theme,
            t!("ui.common.incl_total"),
            format_duration(marker.inclusive_time_ns as f64, time_unit),
            None,
            true,
        )
        .into_any_element(),
    ]);

    section(theme, t!("ui.inspector.marker_summary"))
        .child(
            div()
                .py_1()
                .border_t_1()
                .border_color(theme.table_row_border)
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_xs()
                        .child(div().text_color(theme.cyan).child(tf!(
                            "ui.inspector.self_pct",
                            self_pct = format!("{:.0}", self_pct)
                        )))
                        .child(div().text_color(theme.muted_foreground).child(tf!(
                            "ui.inspector.children_pct",
                            v = format!("{:.0}", 100.0 - self_pct)
                        ))),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(6.))
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .overflow_hidden()
                        .child(
                            div()
                                .w(gpui_kit::relative(self_pct as f32 / 100.0))
                                .h_full()
                                .bg(theme.cyan),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format_duration(marker.self_time_ns as f64, time_unit))
                        .child(format_duration(children_total as f64, time_unit)),
                ),
        )
        .child(kv_group(theme, rows))
}

fn annotations_section(
    theme: &Theme,
    session: &TraceSession,
    slice: &SelectedSlice,
) -> Option<gpui_kit::AnyElement> {
    let track = session.tracks.iter().find(|t| t.id == slice.track_id)?;
    let anns = track.annotations_for(slice.depth, slice.slice_index);
    if anns.is_empty() {
        return None;
    }
    let count = anns.len();
    let rows = anns
        .iter()
        .enumerate()
        .map(|(idx, ann)| {
            let key = session.strings.get(ann.key_id).unwrap_or("key").to_owned();
            let value = match &ann.value {
                AnnotationValue::Bool(v) => v.to_string(),
                AnnotationValue::Int(v) => v.to_string(),
                AnnotationValue::Uint(v) => format_count(*v),
                AnnotationValue::Double(v) => format!("{v:.3}"),
                AnnotationValue::String(sid) => session.strings.get(*sid).unwrap_or("").to_owned(),
            };
            kv_row(theme, key, value, None, idx + 1 == count).into_any_element()
        })
        .collect::<Vec<_>>();
    Some(
        section(theme, t!("ui.inspector.debug_annotations"))
            .child(kv_group(theme, rows))
            .into_any_element(),
    )
}

fn flows_section(
    theme: &Theme,
    session: &TraceSession,
    slice: &SelectedSlice,
    time_unit: TimeUnit,
    workspace: &WeakEntity<Workspace>,
) -> Option<gpui_kit::AnyElement> {
    let edges = flows_for_slice(session, slice.track_id, slice.depth, slice.slice_index);
    if edges.is_empty() {
        return None;
    }
    let count = edges.len();
    let rows = edges
        .into_iter()
        .enumerate()
        .map(|(idx, edge)| {
            let is_outgoing = edge.src_track_id == slice.track_id
                && edge.src_depth == slice.depth
                && edge.src_slice_index as usize == slice.slice_index;
            let (peer_track_id, peer_depth, peer_slice_index) = if is_outgoing {
                (edge.dst_track_id, edge.dst_depth, edge.dst_slice_index)
            } else {
                (edge.src_track_id, edge.src_depth, edge.src_slice_index)
            };
            let peer_track = session.tracks.iter().find(|t| t.id == peer_track_id);
            let peer_track_name = peer_track
                .and_then(|t| session.strings.get(t.name_id))
                .unwrap_or(t!("ui.common.track"));
            let peer_slice_name = peer_track
                .and_then(|t| t.slice(peer_depth, peer_slice_index as usize))
                .and_then(|s| session.strings.get(s.name_id))
                .unwrap_or(t!("ui.common.slice"));
            let dir = if is_outgoing { "→" } else { "←" };
            let latency_ns = edge.dst_ts_ns.saturating_sub(edge.src_ts_ns);
            let accent = match edge.kind {
                FlowKind::CpuToGpu => theme.cyan,
                FlowKind::CrossTrack => theme.blue,
            };
            let ws_jump = workspace.clone();
            div()
                .id(format!("inspector-flow-link-{idx}"))
                .w_full()
                .min_h(px(28.))
                .px_1()
                .py_1()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .cursor_pointer()
                .when(idx + 1 < count, |this| {
                    this.border_b_1().border_color(theme.table_row_border)
                })
                .hover(|style| style.bg(theme.accent))
                .on_click(move |_, _, cx| {
                    let _ = ws_jump.update(cx, |ws, cx| {
                        ws.focus_slice(peer_track_id, peer_depth, peer_slice_index as usize, cx)
                    });
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(format!("{dir} {peer_slice_name}")),
                        )
                        .child(
                            div()
                                .text_size(style::DETAIL)
                                .text_color(theme.muted_foreground)
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(peer_track_name.to_owned()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(accent)
                        .whitespace_nowrap()
                        .child(format!(
                            "+{}",
                            format_duration(latency_ns as f64, time_unit)
                        )),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();
    Some(
        section(theme, t!("ui.inspector.flow_links"))
            .child(kv_group(theme, rows))
            .into_any_element(),
    )
}

fn gpu_bubbles_overview_section(
    theme: &Theme,
    report: &GpuBubbleReport,
    time_unit: TimeUnit,
    workspace: &WeakEntity<Workspace>,
) -> Option<gpui_kit::AnyElement> {
    if report.total_active_ns == 0 && report.bubbles.is_empty() {
        return None;
    }
    let top = report.largest_bubbles(3);
    let top_count = top.len();
    let bubble_rows = top
        .into_iter()
        .enumerate()
        .map(|(idx, bubble)| {
            let start_ns = bubble.start_ns;
            let end_ns = bubble.end_ns;
            let ws_jump = workspace.clone();
            div()
                .id(format!("inspector-gpu-bubble-{idx}"))
                .w_full()
                .min_h(px(28.))
                .px_1()
                .py_1()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .cursor_pointer()
                .when(idx + 1 < top_count, |this| {
                    this.border_b_1().border_color(theme.table_row_border)
                })
                .hover(|style| style.bg(theme.accent))
                .on_click(move |_, _, cx| {
                    let _ = ws_jump.update(cx, |ws, cx| {
                        ws.panels
                            .timeline
                            .update(cx, |panel, cx| panel.focus_range(start_ns, end_ns, cx));
                    });
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.foreground)
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(format!(
                                    "{} → {}",
                                    bubble.prev_slice_name, bubble.next_slice_name
                                )),
                        )
                        .child(
                            div()
                                .text_size(style::DETAIL)
                                .text_color(theme.muted_foreground)
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(bubble.track_name.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.warning)
                        .whitespace_nowrap()
                        .child(format_duration(bubble.duration_ns as f64, time_unit)),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();

    Some(
        section(theme, t!("ui.inspector.observed_gpu_work"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_1()
                                    .child(
                                        div()
                                            .font_family(theme.mono_font_family.clone())
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child(format!("{:.1}%", report.coverage_percent)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(t!("ui.inspector.active")),
                                    ),
                            )
                            .child(if report.bubbles.is_empty() {
                                badge(theme, t!("ui.inspector.n_0_track_gaps"), theme.success)
                            } else {
                                badge(
                                    theme,
                                    tf!("ui.inspector.track_gaps", v = report.bubbles.len()),
                                    theme.warning,
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tf!(
                                "ui.inspector.covered",
                                v = format_duration(report.total_active_ns as f64, time_unit)
                            ))
                            .child(div().text_color(theme.warning).child(tf!(
                                "ui.inspector.gaps",
                                v = format_duration(report.total_bubble_ns as f64, time_unit)
                            ))),
                    ),
            )
            .when(!bubble_rows.is_empty(), |this| {
                this.child(kv_group(theme, bubble_rows))
            })
            .into_any_element(),
    )
}

impl InspectorPanel {
    /// Run evidence queries only on request and keep expensive work off the UI thread.
    fn frame_evidence(
        &self,
        session: &std::sync::Arc<TraceSession>,
        budget: u64,
        unit: TimeUnit,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = crate::style::ChromeStyle::panel_theme(cx.theme());
        let cached = self
            .analysis
            .as_ref()
            .filter(|(s, b, _)| *b == budget && s.ptr_eq(&std::sync::Arc::downgrade(session)));
        let mut body = div().flex().flex_col().gap_1().text_xs();
        for warning in &session.warnings {
            body = body.child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(tr(warning).to_owned()),
            );
        }
        let Some((_, _, a)) = cached else {
            let trace = session.clone();
            return body
                .child(
                    style::button("inspect-frame-evidence")
                        .secondary()
                        .label(if self.analyzing {
                            t!("ui.inspector.analyzing")
                        } else {
                            t!("ui.inspector.analyze_frame_pacing_and_queues")
                        })
                        .disabled(self.analyzing)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.analyzing = true;
                            cx.notify();
                            let trace = trace.clone();
                            let task = cx.background_executor().spawn(async move {
                                let analysis =
                                    insights_query::analysis::analyze(&trace, budget, 0, 5);
                                (std::sync::Arc::downgrade(&trace), analysis)
                            });
                            cx.spawn(async move |this, cx| {
                                let (s, a) = task.await;
                                let _ = this.update(cx, |this, cx| {
                                    this.analysis = Some((s, budget, a));
                                    this.analyzing = false;
                                    cx.notify();
                                });
                            })
                            .detach();
                        })),
                )
                .into_any_element();
        };
        if let Some(f) = &a.frames {
            body = body
                .child(panel_label(&theme, t!("ui.inspector.frame_pacing")))
                .child(tf!(
                    "ui.inspector.n_1_pct_low_fps_p99_9",
                    p0 = format!("{:.1}", f.one_percent_low_fps),
                    p1 = format_duration(f.p999_ns as f64, unit)
                ))
                .child(div().text_color(theme.muted_foreground).child(tf!(
                    "ui.inspector.episodes_warm_up_frames_skipped",
                    p0 = a.episode_count,
                    p1 = a.skipped_warmup
                )));
        }
        for (i, e) in a.episodes.iter().enumerate() {
            let ws = self.workspace.clone();
            let bounds = (e.start_ns, e.end_ns);
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .pt_1()
                .border_t_1()
                .border_color(theme.table_row_border)
                .child(
                    Button::new(format!("jump-excursion-{i}"))
                        .ghost()
                        .xsmall()
                        .label(format!(
                            "#{} · {} · {}",
                            e.worst_frame,
                            format_duration(e.duration_ns as f64, unit),
                            tr(e.kind)
                        ))
                        .on_click(move |_, _, cx| {
                            let _ = ws.update(cx, |ws, cx| {
                                ws.focus_debug_frame(None, bounds, cx);
                            });
                        }),
                );
            if let Some(id) = e.evidence.reference_frame {
                card = card.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(tf!("ui.inspector.compared_with_num", id = id)),
                );
                for v in e.evidence.contributors.iter().take(3) {
                    card = card.child(tf!(
                        "ui.inspector.ms_self_calls",
                        p0 = tr(v.domain.label()),
                        p1 = v.path.last().map_or("", String::as_str),
                        p2 = format!("{:+.2}", v.self_delta_ns as f64 / 1e6),
                        p3 = format!("{:+}", v.calls_delta)
                    ));
                }
                for v in e.evidence.counters.iter().take(3) {
                    card = card.child(format!(
                        "{} {:+.2} {}",
                        v.name,
                        v.delta,
                        v.unit.as_deref().unwrap_or("")
                    ));
                }
                for hint in &e.evidence.checks {
                    card = card.child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(tr(hint).to_owned()),
                    );
                }
            } else {
                card = card.child(t!("ui.inspector.no_nearby_unaffected_reference_frame"));
            }
            body = body.child(card);
        }
        let q = &a.scheduling;
        if let Some(ns) = q.submit_to_gpu_p95_ns {
            body = body.child(tf!(
                "ui.inspector.submit_to_gpu_p95_links",
                p0 = format_duration(ns as f64, unit),
                p1 = q.submit_count
            ));
        }
        for (key, ns) in q.waits_ns.iter().chain(&q.queue_overlap_ns) {
            body = body.child(format!(
                "{} · {}",
                key.replace('_', " "),
                format_duration(*ns as f64, unit)
            ));
        }
        body.into_any_element()
    }
}
