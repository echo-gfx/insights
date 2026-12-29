//! Inspect the same frame across sources. Each jump resolves the instance in
//! its own recording and preserves the measurement on the shared axis.
use super::sources::{Alignment, clock_error_label};
use super::*;
use crate::{session::format_duration, style, theme::TimeUnit};
use gpui_kit::{
    AnyElement, ClipboardItem, FontWeight, TestSupportExt, WeakEntity, assets::IconName,
};
use insights_query::window::{BoundaryCounts, BoundaryEvent, ClockSensitivity, WindowEvidence};
use std::fmt::Write;

fn totals(evidence: &WindowEvidence) -> String {
    tf!(
        "ui.sources.totals",
        spans = evidence.spans,
        samples = evidence.samples(),
        counters = evidence.counter_samples
    )
}

fn boundary_note(clock: ClockSensitivity) -> String {
    let mut lines = vec![tf!(
        "ui.sources.clock_uncertainty",
        error = clock_error_label(clock.error_ns)
    )];
    if clock.spans != BoundaryCounts::default() {
        lines.push(tf!(
            "ui.sources.edge_spans",
            inside = clock.spans.inside,
            outside = clock.spans.outside
        ));
    }
    if clock.samples != BoundaryCounts::default() {
        lines.push(tf!(
            "ui.sources.edge_samples",
            inside = clock.samples.inside,
            outside = clock.samples.outside
        ));
    }
    lines.join("\n")
}

// Share the exact same ranking, labels and units with the clipboard summary.
fn highlights(
    evidence: &WindowEvidence,
    unit: TimeUnit,
) -> impl Iterator<Item = (&'static str, &'static str, Instance, String)> {
    // Give a category winner its more specific label, even if it
    // also has the longest overlap across the whole recording.
    let longest = evidence
        .longest
        .filter(|v| ![evidence.gc_pause, evidence.wait, evidence.io].contains(&Some(*v)));
    let spans = [
        ("longest", t!("ui.sources.longest"), longest),
        ("gc", t!("ui.sources.gc_pause"), evidence.gc_pause),
        ("wait", t!("ui.sources.wait"), evidence.wait),
        ("io", t!("ui.sources.io"), evidence.io),
    ]
    .into_iter()
    .filter_map(move |(key, label, span)| {
        let v = span?;
        Some((
            key,
            label,
            v.instance,
            format_duration(v.duration_ns as f64, unit),
        ))
    });
    let samples = [
        ("cpu", t!("ui.sources.cpu_samples"), evidence.cpu),
        (
            "allocation",
            t!("ui.sources.allocation_samples"),
            evidence.allocation,
        ),
    ]
    .into_iter()
    .filter_map(|(key, label, peak)| {
        let peak = peak?;
        Some((
            key,
            label,
            peak.first,
            format!("{} / {}", peak.count, peak.total),
        ))
    });
    spans.chain(samples)
}

impl Workspace {
    /// A short, pasteable account of one measured frame. Use file names only
    /// and include alignment and coverage even when a source has no events.
    fn selection_summary(&self) -> Option<String> {
        let scope @ (lo, hi) = self.evidence_scope()?;
        if self.sources.evidence.is_empty() {
            return None;
        }
        let unit = self.prefs.time_unit;
        let mut text = format!("{} · [{lo}, {hi}) ns", t!("ui.sources.evidence"));
        if let Some((owner, number)) = self.scope_frame() {
            let slot = self.timeline_slot(TimelineTarget::Source(owner))?;
            let _ = write!(text, " · {} #{number}", slot.label());
        }
        for (index, source) in self.source_views().enumerate() {
            let result = self.sources.evidence.get(index)?;
            if source.id != result.id {
                return None;
            }
            let _ = write!(
                text,
                "\n{} · {} · {} {:+} ns",
                source.slot.label(),
                source.alignment_label(),
                t!("ui.sources.offset"),
                source.start_offset()
            );
            if let Some(clock) = result.sensitivity {
                let _ = write!(text, " · {}", boundary_note(clock).replace('\n', " · "));
            }
            let Some(evidence) = &result.window else {
                let _ = write!(text, " · {}", t!("ui.sources.no_coverage"));
                continue;
            };
            let (start, end) = source.local_range(scope)?;
            let _ = write!(
                text,
                " · {} · {}",
                tf!(
                    "ui.sources.coverage",
                    time = format_duration((end - start) as f64, unit)
                ),
                totals(evidence)
            );
            for (_, label, hit, value) in highlights(evidence, unit) {
                let slice = SelectedSlice::from_hit(&source.slot.session, hit)?;
                let start = source.mapping.to_axis(slice.start_ns.into());
                let _ = write!(
                    text,
                    "\n  - {label} · {value} · {} · {} · ",
                    slice.name, slice.track_name
                );
                if slice.sample {
                    let _ = write!(text, "{start} ns");
                } else {
                    let end = source.mapping.to_axis(slice.end_ns().into());
                    let _ = write!(text, "[{start}, {end}) ns");
                }
            }
        }
        Some(text)
    }

    pub(crate) fn source_evidence(
        &self,
        workspace: &WeakEntity<Workspace>,
        theme: &Theme,
    ) -> Option<AnyElement> {
        let scope = self.evidence_scope()?;
        let unit = self.prefs.time_unit;
        let copy = workspace.clone();
        let mut section = div()
            .id("source-evidence")
            .flex()
            .flex_col()
            .gap_1()
            .mb(style::GROUP_GAP)
            .text_size(style::DETAIL)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(style::panel_label(theme, t!("ui.sources.evidence")))
                    .when(
                        self.sources.evidence.len() == self.source_views().count(),
                        |row| {
                            row.child(
                                style::icon_button(
                                    "copy-source-evidence",
                                    IconName::Copy,
                                    t!("ui.sources.copy_evidence"),
                                )
                                .size(style::CONTROL)
                                .on_click(move |_, _, cx| {
                                    let _ = copy.update(cx, |ws, cx| {
                                        if let Some(text) = ws.selection_summary() {
                                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                                            ws.status_message =
                                                Some(t!("ui.sources.evidence_copied").into());
                                            cx.notify();
                                        }
                                    });
                                }),
                            )
                        },
                    ),
            );
        if self
            .source_views()
            .any(|s| s.alignment == Alignment::Relative)
        {
            section = section.child(
                div()
                    .text_color(theme.warning)
                    .child(t!("ui.sources.uncalibrated")),
            );
        }
        if self.sources.evidence.is_empty() {
            return Some(
                section
                    .child(t!("ui.common.computing_statistics"))
                    .into_any_element(),
            );
        }
        let selected_frame = self.scope_frame();
        for (index, source) in self.source_views().enumerate() {
            let id = source.id;
            let activate = workspace.clone();
            let coverage = source.local_range(scope).map_or_else(
                || t!("ui.sources.no_coverage").to_owned(),
                |(lo, hi)| {
                    tf!(
                        "ui.sources.coverage",
                        time = format_duration((hi - lo) as f64, unit)
                    )
                },
            );
            let mut row = div()
                .flex()
                .flex_col()
                .gap_1()
                .pt_1()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .id(format!("evidence-source-{index}"))
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_color(if self.source_active(id) {
                            theme.cyan
                        } else {
                            theme.foreground
                        })
                        .hover(|s| s.bg(theme.accent))
                        .on_click(move |_, _, cx| {
                            let _ = activate.update(cx, |ws, cx| ws.show_source(id, cx));
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis_middle()
                                .whitespace_nowrap()
                                .font_weight(FontWeight::MEDIUM)
                                .child(source.slot.label()),
                        )
                        .when_some(
                            selected_frame.filter(|(owner, _)| *owner == id),
                            |el, (_, n)| el.child(style::badge(theme, format!("#{n}"), theme.cyan)),
                        )
                        .child(div().text_color(theme.muted_foreground).child(coverage)),
                );
            let result = self.sources.evidence.iter().find(|r| r.id == id);
            if let Some(clock) = result.and_then(|r| r.sensitivity) {
                let mut note = boundary_note(clock);
                if self.source_active(id)
                    && let Some(event) = self.selected_boundary_event()
                {
                    note.push('\n');
                    note.push_str(match event {
                        BoundaryEvent::MayLeave => t!("ui.sources.selected_may_leave"),
                        BoundaryEvent::MayEnter => t!("ui.sources.selected_may_enter"),
                    });
                }
                row = row.child(
                    div()
                        .id(format!("source-clock-edges-{index}"))
                        .test_support()
                        .text_color(theme.warning)
                        .child(note)
                        .tooltip(|window, cx| {
                            style::tooltip(t!("ui.sources.edge_tip"), cx.theme())
                                .max_w(px(340.))
                                .build(window, cx)
                        }),
                );
            }
            if let Some(evidence) = result.and_then(|r| r.window.as_ref()) {
                row = row.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(totals(evidence)),
                );
                for (key, label, hit, value) in highlights(evidence, unit) {
                    let Some(slice) = SelectedSlice::from_hit(&source.slot.session, hit) else {
                        continue;
                    };
                    let jump = workspace.clone();
                    let snapshot = std::sync::Arc::downgrade(&source.slot.session);
                    let mut hint = format!("{} · {}", slice.track_name, slice.name);
                    if slice.sample {
                        hint.push('\n');
                        hint.push_str(t!("ui.sources.peak_tip"));
                    }
                    row = row.child(
                        div()
                            .id(format!("source-hit-{index}-{key}"))
                            .test_support()
                            .flex()
                            .flex_col()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.accent))
                            .tooltip(move |window, cx| {
                                style::tooltip(hint.clone(), cx.theme())
                                    .max_w(px(520.))
                                    .build(window, cx)
                            })
                            .on_click(move |_, _, cx| {
                                let _ = jump.update(cx, |ws, cx| {
                                    if ws.timeline_slot(TimelineTarget::Source(id)).is_some_and(
                                        |slot| {
                                            snapshot.as_ptr()
                                                == std::sync::Arc::as_ptr(&slot.session)
                                        },
                                    ) {
                                        ws.reveal_evidence(id, hit, cx);
                                    }
                                });
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_color(theme.muted_foreground)
                                    .child(label)
                                    .child(
                                        div()
                                            .font_family(theme.mono_font_family.clone())
                                            .text_color(theme.foreground)
                                            .child(value),
                                    ),
                            )
                            .child(
                                div()
                                    .text_color(theme.cyan)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(slice.name),
                            ),
                    );
                }
            }
            section = section.child(row);
        }
        Some(section.into_any_element())
    }
}
