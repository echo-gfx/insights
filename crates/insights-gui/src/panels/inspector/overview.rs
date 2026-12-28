//! Session overview view: frame budget KPI, frame pacing evidence, GPU gaps,
//! slowest frames, and capture device details.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::theme::{ActiveTheme, Theme};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::{
    AnyElement, Context, FontWeight, Role, TestSupportExt, WeakEntity, div, prelude::*, px,
};
use insights_i18n::{t, tf, tr};
use insights_model::{DeviceInfo, TraceSession};
use insights_query::GpuBubbleReport;

use crate::session::{FrameSummaryStats, format_duration, format_tick};
use crate::style::{self, badge, kv_group, kv_row, panel_label, section};
use crate::theme::TimeUnit;
use crate::workspace::Workspace;

use super::InspectorPanel;

pub(super) struct OverviewParams<'a> {
    pub theme: &'a Theme,
    pub session: &'a Arc<TraceSession>,
    pub frame_stats: &'a FrameSummaryStats,
    pub gpu_bubbles: &'a GpuBubbleReport,
    pub linked_section: AnyElement,
    pub time_unit: TimeUnit,
    pub target_fps: u32,
    pub budget_ns: u64,
}

impl InspectorPanel {
    pub(super) fn render_overview_view(
        &self,
        params: OverviewParams<'_>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let OverviewParams {
            theme,
            session,
            frame_stats,
            gpu_bubbles,
            linked_section,
            time_unit,
            target_fps,
            budget_ns,
        } = params;

        if session.source_format == insights_model::SourceFormat::Jfr {
            let missing = session.tracks.is_empty() && session.counters.is_empty();
            return div()
                .flex()
                .flex_col()
                .gap(style::GROUP_GAP)
                .child(
                    section(theme, "JDK Flight Recorder")
                        .children(session.warnings.iter().map(|warning| {
                            div()
                                .text_size(style::TEXT)
                                .text_color(if missing {
                                    theme.warning
                                } else {
                                    theme.muted_foreground
                                })
                                .child(tr(warning).to_owned())
                        }))
                        .when(!missing, |el| {
                            el.child(kv_group(
                                theme,
                                vec![
                                    kv_row(
                                        theme,
                                        t!("ui.common.tracks"),
                                        session.tracks.len().to_string(),
                                        None,
                                        false,
                                    )
                                    .into_any_element(),
                                    kv_row(
                                        theme,
                                        t!("ui.sources.counters"),
                                        session.counters.len().to_string(),
                                        None,
                                        true,
                                    )
                                    .into_any_element(),
                                ],
                            ))
                        }),
                )
                .child(linked_section)
                .into_any_element();
        }

        let over_budget = frame_stats.over_budget_count(budget_ns);
        let budget_status = if frame_stats.frame_count == 0 {
            badge(theme, t!("ui.inspector.no_frames"), theme.muted_foreground)
        } else if over_budget == 0 {
            badge(theme, t!("ui.inspector.on_budget"), theme.success)
        } else {
            badge(
                theme,
                tf!("ui.inspector.over_budget", over_budget = over_budget),
                theme.warning,
            )
        };
        let frame_budget = section(theme, t!("ui.inspector.frame_budget"))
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
                theme,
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
                el.child(style::rule(theme))
                    .child(div().children(pairs.map(|pair| {
                        div().flex().gap_3().children(pair.map(|(label, value)| {
                            div().flex_1().min_w_0().child(kv_row(
                                theme,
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
                        .test_support()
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
            kv_group(theme, rows)
        });

        let gpu_bubbles_card = gpu_bubbles_overview_section(
            theme,
            gpu_bubbles,
            session.start_ns,
            time_unit,
            &self.workspace,
        );

        div()
            .flex()
            .flex_col()
            .gap(style::GROUP_GAP)
            .child(frame_budget)
            .child(self.frame_evidence(session, budget_ns, time_unit, cx))
            .when_some(gpu_bubbles_card, |this, card| this.child(card))
            .when_some(slowest_section, |this, card| {
                this.child(section(theme, t!("ui.inspector.slowest_frames")).child(card))
            })
            .child(linked_section)
            .when_some(device_section(theme, &session.device), |el, section| {
                el.child(section)
            })
            .into_any_element()
    }

    /// Run evidence queries only on request and keep expensive work off the UI thread.
    fn frame_evidence(
        &self,
        session: &Arc<TraceSession>,
        budget: u64,
        unit: TimeUnit,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let cached = self
            .analysis
            .as_ref()
            .filter(|(s, b, _)| *b == budget && s.ptr_eq(&Arc::downgrade(session)));
        let mut body = div().flex().flex_col().gap_1().text_xs();
        for (index, warning) in session.warnings.iter().enumerate() {
            let line = div().text_color(theme.muted_foreground);
            // The producer names can be long. Keep them intact in the details,
            // along with the manifest option for selecting a single producer.
            if let Some(tracks) = warning
                .strip_prefix("Multiple GPU frame tracks with different boundaries (")
                .and_then(|s| s.strip_suffix("). Select columns.track_prefix for gating."))
            {
                let detail = tf!("ui.inspector.gpu_frame_track_details", tracks = tracks);
                body = body.child(
                    line.id(("gpu-frame-warning", index))
                        .test_support()
                        .role(Role::Note)
                        .aria_label(t!("ui.inspector.gpu_frame_track_conflict"))
                        .aria_description(detail.clone())
                        .child(t!("ui.inspector.gpu_frame_track_conflict"))
                        .tooltip(move |window, cx| {
                            style::tooltip(detail.clone(), cx.theme())
                                .max_w(px(400.))
                                .build(window, cx)
                        }),
                );
            } else {
                body = body.child(line.child(tr(warning).to_owned()));
            }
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
                                (Arc::downgrade(&trace), analysis)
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
                .child(panel_label(theme, t!("ui.inspector.frame_pacing")))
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

fn device_section(theme: &Theme, device: &DeviceInfo) -> Option<AnyElement> {
    let fields = [
        ("GPU", device.name.as_deref()),
        (t!("ui.inspector.vendor"), device.vendor.as_deref()),
        (t!("ui.inspector.backend"), device.backend.as_deref()),
    ];
    let mut rows = fields
        .into_iter()
        .filter_map(|(label, value)| {
            let value = value?.trim();
            (!value.is_empty()
                && !value.eq_ignore_ascii_case("unknown")
                && value != t!("ui.inspector.unknown"))
            .then_some((label, value))
        })
        .peekable();
    rows.peek()?;
    let mut entries = Vec::new();
    while let Some((label, value)) = rows.next() {
        entries.push(
            kv_row(theme, label, value.to_owned(), None, rows.peek().is_none()).into_any_element(),
        );
    }
    Some(
        section(theme, t!("ui.inspector.device"))
            .id("device-section")
            .test_support()
            .role(Role::Group)
            .child(kv_group(theme, entries))
            .into_any_element(),
    )
}

fn gpu_bubbles_overview_section(
    theme: &Theme,
    report: &GpuBubbleReport,
    recording_start: u64,
    time_unit: TimeUnit,
    workspace: &WeakEntity<Workspace>,
) -> Option<AnyElement> {
    if report.total_active_ns == 0 && report.bubbles.is_empty() {
        return None;
    }
    let top = report.largest_bubbles(3);
    let starts = top
        .iter()
        .map(|gap| gap.start_ns.saturating_sub(recording_start))
        .collect::<Vec<_>>();
    let ticks = starts
        .iter()
        .map(|&ns| format_tick(ns, time_unit))
        .collect::<Vec<_>>();
    let bubble_rows = top
        .iter()
        .enumerate()
        .map(|(idx, bubble)| {
            let start_ns = bubble.start_ns;
            let end_ns = bubble.end_ns;
            let ws_jump = workspace.clone();
            let title = format!("{} → {}", bubble.prev_slice_name, bubble.next_slice_name);
            let duration = format_duration(bubble.duration_ns as f64, time_unit);
            // Seconds rounded for ruler ticks can hide two gaps a few ms apart.
            let offset = if ticks
                .iter()
                .enumerate()
                .any(|(i, tick)| tick == &ticks[idx] && starts[i] != starts[idx])
            {
                let ns = starts[idx];
                format!("+{}.{:03} µs", ns / 1_000, ns % 1_000)
            } else {
                format!("+{}", ticks[idx])
            };
            let description = format!("{title} · {} · {offset} · {duration}", bubble.track_name);
            let line = |name: String, value: String, color, size| {
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .text_size(size)
                    .whitespace_nowrap()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(color)
                            .child(value),
                    )
            };
            div()
                .when(idx + 1 < top.len(), |this| {
                    this.border_b_1().border_color(theme.table_row_border)
                })
                .child(
                    style::button(format!("inspector-gpu-bubble-{idx}"))
                        .ghost()
                        .w_full()
                        .h(px(46.))
                        .px_1()
                        .accessibility_label(description.clone())
                        .tooltip(description)
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    line(title, duration, theme.warning, style::TEXT)
                                        .text_color(theme.foreground),
                                )
                                .child(
                                    line(
                                        bubble.track_name.clone(),
                                        offset,
                                        theme.muted_foreground,
                                        style::DETAIL,
                                    )
                                    .text_color(theme.muted_foreground),
                                ),
                        )
                        .on_click(move |_, _, cx| {
                            let _ = ws_jump.update(cx, |ws, cx| {
                                ws.source_timeline().update(cx, |panel, cx| {
                                    panel.focus_range(start_ns, end_ns, cx)
                                });
                            });
                        }),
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
