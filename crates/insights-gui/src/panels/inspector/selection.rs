//! Selected slice instance, marker statistics, debug annotations, and causal flow links.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::theme::Theme;
use gpui_kit::{AnyElement, FontWeight, IntoElement, WeakEntity, div, prelude::*, px};
use insights_i18n::{t, tf, tr};
use insights_model::{AnnotationValue, FlowKind, TraceSession};
use insights_query::{MarkerSummary, flows_for_slice};

use crate::session::{format_count, format_duration};
use crate::style::{self, kv_group, kv_row, section};
use crate::theme::TimeUnit;
use crate::workspace::{SelectedSlice, Workspace};

use super::InspectorPanel;

pub(super) struct SelectionParams<'a> {
    pub theme: &'a Theme,
    pub session: &'a TraceSession,
    pub frame_count: usize,
    pub selected_slice: Option<SelectedSlice>,
    pub selected_marker: Option<&'a MarkerSummary>,
    pub linked_section: AnyElement,
    pub time_unit: TimeUnit,
}

impl InspectorPanel {
    pub(super) fn render_selection_view(&self, params: SelectionParams<'_>) -> AnyElement {
        let SelectionParams {
            theme,
            session,
            frame_count,
            selected_slice,
            selected_marker,
            linked_section,
            time_unit,
        } = params;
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
            .and_then(|slice| annotations_section(theme, session, slice));
        let flows_card = selected_slice
            .as_ref()
            .and_then(|slice| flows_section(theme, session, slice, time_unit, &self.workspace));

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
                                                    panel.focus_range(s.start_ns, s.end_ns(), cx)
                                                });
                                            } else if let Some(key) = &ws.selection {
                                                ws.focus_marker(key.domain, path.clone(), cx);
                                            }
                                        });
                                    }),
                            ),
                        )
                    }),
            )
            .when_some(selected_slice, |this, slice| {
                this.child(instance_section(
                    theme,
                    &slice,
                    selected_marker,
                    world_start,
                    time_unit,
                ))
            })
            .child(section(theme, t!("ui.inspector.debug_context")).child(linked_section))
            .when_some(annotations_card, |this, card| this.child(card))
            .when_some(flows_card, |this, card| this.child(card))
            .when_some(selected_marker, |this, marker| {
                this.child(marker_summary_section(
                    theme,
                    marker,
                    frame_count,
                    time_unit,
                ))
            })
            .into_any_element()
    }
}

fn instance_section(
    theme: &Theme,
    slice: &SelectedSlice,
    marker: Option<&MarkerSummary>,
    world_start: u64,
    time_unit: TimeUnit,
) -> impl IntoElement + use<> {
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
) -> impl IntoElement + use<> {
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
                insights_model::TrackDomain::Gpu => theme.cyan,
                insights_model::TrackDomain::Cpu => theme.blue,
                insights_model::TrackDomain::Other => theme.muted_foreground,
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
) -> Option<AnyElement> {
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
) -> Option<AnyElement> {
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
