//! Tracy/RGP-style frame overview strip: full-height per-frame duration
//! histogram with configurable target FPS budget line, click-to-zoom, and
//! drag-brush range selection.

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::theme::{ActiveTheme, Theme};
use gpui_kit::{
    Context, Font, FontWeight, Hsla, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, SharedString, TextAlign, TextRun, bounds, canvas, div, fill, hsla, point,
    prelude::*, px, size,
};
use insights_i18n::{t, tf};
use insights_model::TraceSession;
use insights_query::GpuBubbleReport;

use crate::session::{FrameSummaryStats, format_tick};
use crate::theme::TimeUnit;

use super::{FrameStripDrag, TimelinePanel};

/// Frame overview strip height at the top of the timeline.
const FRAME_STRIP_HEIGHT: f32 = 46.0;
/// Use the same height for the reference guide's top inset.
pub(super) fn strip_container(compact: bool) -> gpui_kit::Div {
    div()
        .h(px(FRAME_STRIP_HEIGHT))
        .flex_shrink_0()
        .when(compact, |strip| {
            strip
                .h(gpui_kit::relative(0.22))
                .min_h(crate::style::CONTROL)
                .max_h(px(28.))
        })
}

pub(super) struct FrameCache {
    budget: u64,
    dark: bool,
    bars: std::rc::Rc<Vec<(f32, f32, f32, Hsla)>>,
}
fn frame_bar_color(dur_ns: u64, budget_ns: u64, theme: &Theme) -> Hsla {
    let tier = if dur_ns <= budget_ns / 2 {
        0
    } else if dur_ns <= budget_ns {
        1
    } else if dur_ns <= budget_ns.saturating_mul(2) {
        2
    } else {
        3
    };
    crate::palette::TimelinePalette::get(theme.is_dark()).frame[tier]
}

pub(super) struct FrameStripParams<'a> {
    pub theme: &'a Theme,
    pub session: &'a TraceSession,
    pub frame_stats: &'a FrameSummaryStats,
    pub gpu_bubbles: &'a GpuBubbleReport,
    pub budget_ns: u64,
    pub time_unit: TimeUnit,
    pub label_width: f32,
    pub window_label: &'a str,
    pub measure_text: Option<&'a str>,
    pub crosshair_rel_ns: Option<u64>,
    pub collapsible_ids: &'a [u32],
    pub any_expanded: bool,
}

impl TimelinePanel {
    /// Full-height frame duration histogram with target FPS budget line,
    /// click-to-zoom frame navigation, viewport-box dragging, brush selection,
    /// and docked timeline controls on the right edge.
    pub(super) fn frame_strip(
        &self,
        params: FrameStripParams<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let FrameStripParams {
            theme,
            session,
            frame_stats,
            gpu_bubbles,
            budget_ns,
            time_unit,
            label_width,
            window_label,
            measure_text,
            crosshair_rel_ns,
            collapsible_ids,
            any_expanded,
        } = params;
        let dark = theme.is_dark();
        let world_start = self.viewport.world_start();
        let world_dur_u64 = self.viewport.world_duration().max(1);
        let world_dur = world_dur_u64 as f64;
        let (vis_start, vis_end) = self.viewport.visible_range();
        let is_zoomed =
            vis_end.saturating_sub(vis_start) < world_dur_u64.saturating_sub(world_dur_u64 / 200);
        let vis_left_ratio = ((vis_start.saturating_sub(world_start)) as f64 / world_dur) as f32;
        let vis_right_ratio = ((vis_end.saturating_sub(world_start)) as f64 / world_dur) as f32;

        let max_dur = frame_stats
            .max_ns
            .max((budget_ns as f64 * 1.25) as u64)
            .max(1) as f64;
        let mut cache = self.frame_cache.borrow_mut();
        if cache
            .as_ref()
            .is_none_or(|c| c.budget != budget_ns || c.dark != dark)
        {
            let bars: Vec<(f32, f32, f32, Hsla)> = session
                .frames
                .iter()
                .map(|frame| {
                    let dur = frame.end_ns.saturating_sub(frame.start_ns);
                    let x0 =
                        ((frame.start_ns.saturating_sub(world_start)) as f64 / world_dur) as f32;
                    let x1 = ((frame.end_ns.saturating_sub(world_start)) as f64 / world_dur) as f32;
                    let h_ratio = (dur as f64 / max_dur).clamp(0.10, 1.0) as f32;
                    (x0, x1, h_ratio, frame_bar_color(dur, budget_ns, theme))
                })
                .collect();

            *cache = Some(FrameCache {
                budget: budget_ns,
                dark,
                bars: std::rc::Rc::new(bars),
            });
        }
        let bars = cache.as_ref().unwrap().bars.clone();
        let brush_ratios = match self.frame_drag {
            Some(FrameStripDrag::Brush {
                anchor_ns,
                current_ns,
            }) => {
                let lo = anchor_ns.min(current_ns);
                let hi = anchor_ns.max(current_ns);
                Some((
                    ((lo.saturating_sub(world_start)) as f64 / world_dur) as f32,
                    ((hi.saturating_sub(world_start)) as f64 / world_dur) as f32,
                ))
            }
            _ => None,
        };

        let budget_ratio = (budget_ns as f64 / max_dur).clamp(0.05, 0.94) as f32;
        let budget_label = format!("{:.1} ms", budget_ns as f64 / 1_000_000.0);
        let budget_line_color = if dark {
            theme.yellow.opacity(0.75)
        } else {
            hsla(32.0 / 360.0, 0.85, 0.38, 0.72)
        };
        let budget_ink = if dark {
            theme.yellow
        } else {
            hsla(28.0 / 360.0, 0.88, 0.26, 0.98)
        };
        let label_pill_bg = theme.popover.opacity(0.92);
        let label_pill_border = theme.border.opacity(0.9);
        let dim_overlay = if dark {
            hsla(220.0 / 360.0, 0.20, 0.04, 0.55)
        } else {
            hsla(220.0 / 360.0, 0.20, 0.14, 0.14)
        };
        let viewport_edge = theme.cyan.opacity(0.95);
        let brush_fill = theme.cyan.opacity(0.28);
        let strip_bg = theme.group_box;
        let mono_font = theme.mono_font_family.clone();
        let bounds_cell = self.frame_bounds.clone();
        let fps_label = format!("{:.1} fps", frame_stats.avg_fps);
        let (sub_text, sub_highlight) = if let Some(measure) = measure_text {
            (measure.to_owned(), true)
        } else if let Some(rel_ns) = crosshair_rel_ns {
            (format!("@ {}", format_tick(rel_ns, time_unit)), false)
        } else {
            (
                tf!("ui.timeline.window_2", window_label = window_label),
                false,
            )
        };
        let compact = self.compact;
        let collapse_ids = collapsible_ids.to_vec();
        let label_hint = if sub_highlight {
            t!("ui.timeline.measured_duration_percentage_of_the")
        } else {
            t!("ui.timeline.click_frame_to_jump_drag_viewport")
        };
        let label = if compact && !sub_highlight {
            tf!(
                "ui.timeline.f",
                v = session.frames.len(),
                window_label = window_label
            )
        } else {
            sub_text
        };
        let frame_summary = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .whitespace_nowrap()
                    .child(tf!("ui.timeline.frames", v = session.frames.len())),
            )
            .child(
                div()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(10.))
                    .text_color(theme.muted_foreground)
                    .whitespace_nowrap()
                    .child(fps_label),
            );

        strip_container(compact)
            .flex()
            .items_center()
            .bg(strip_bg)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("frame-strip-label")
                    .w(px(label_width))
                    .h_full()
                    .px_2p5()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_0p5()
                    .bg(theme.sidebar)
                    .border_r_1()
                    .border_color(theme.border)
                    .tooltip(move |window, cx| {
                        crate::style::tooltip(label_hint, cx.theme()).build(window, cx)
                    })
                    .when(!compact, |el| el.child(frame_summary))
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(if compact && !sub_highlight { 11. } else { 10. }))
                            .text_color(if sub_highlight {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            })
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(label),
                    ),
            )
            .child(
                div()
                    .id("frame-strip-canvas")
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            let Some(bounds) = this.frame_bounds.get() else {
                                return;
                            };
                            let width = f32::from(bounds.size.width).max(1.0);
                            let ratio = (f32::from(event.position.x - bounds.origin.x) / width)
                                .clamp(0.0, 1.0);
                            let world_start = this.viewport.world_start();
                            let world_dur = this.viewport.world_duration().max(1);
                            let ns = world_start + (ratio as f64 * world_dur as f64) as u64;
                            let (vis_start, vis_end) = this.viewport.visible_range();
                            let vis_dur = vis_end.saturating_sub(vis_start);
                            let zoomed = vis_dur < world_dur.saturating_sub(world_dur / 200);
                            if zoomed && ns >= vis_start && ns <= vis_end {
                                this.frame_drag = Some(FrameStripDrag::PanViewport {
                                    anchor_ns: ns,
                                    initial_vis_start: this.viewport.axis().0,
                                });
                            } else {
                                this.frame_drag = Some(FrameStripDrag::Brush {
                                    anchor_ns: ns,
                                    current_ns: ns,
                                });
                            }
                            this.viewport_changed(cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        let Some(drag) = this.frame_drag else {
                            return;
                        };
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.frame_drag = None;
                            cx.notify();
                            return;
                        }
                        let Some(bounds) = this.frame_bounds.get() else {
                            return;
                        };
                        let width = f32::from(bounds.size.width).max(1.0);
                        let ratio =
                            (f32::from(event.position.x - bounds.origin.x) / width).clamp(0.0, 1.0);
                        let ns = this.viewport.world_start()
                            + (ratio as f64 * this.viewport.world_duration().max(1) as f64) as u64;
                        match drag {
                            FrameStripDrag::PanViewport {
                                anchor_ns,
                                initial_vis_start,
                                ..
                            } => {
                                let delta = ns as i128 - anchor_ns as i128;
                                let next_start = initial_vis_start + delta;
                                this.viewport.set_axis(
                                    next_start,
                                    next_start + this.viewport.visible_duration() as i128,
                                );
                                this.hovered = None;
                            }
                            FrameStripDrag::Brush { anchor_ns, .. } => {
                                this.frame_drag = Some(FrameStripDrag::Brush {
                                    anchor_ns,
                                    current_ns: ns,
                                });
                            }
                        }
                        this.viewport_changed(cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseUpEvent, _, cx| {
                            let Some(drag) = this.frame_drag.take() else {
                                return;
                            };
                            let Some(bounds) = this.frame_bounds.get() else {
                                return;
                            };
                            let width = f32::from(bounds.size.width).max(1.0);
                            let world_dur = this.viewport.world_duration().max(1) as f64;
                            match drag {
                                FrameStripDrag::PanViewport { anchor_ns, .. } => {
                                    let ratio = (f32::from(event.position.x - bounds.origin.x)
                                        / width)
                                        .clamp(0.0, 1.0);
                                    let end_ns = this.viewport.world_start()
                                        + (ratio as f64 * world_dur) as u64;
                                    let moved_px = (anchor_ns.abs_diff(end_ns) as f64 / world_dur
                                        * width as f64)
                                        .abs();
                                    if moved_px <= 3.0 {
                                        let Ok(frame_range) =
                                            this.workspace.read_with(cx, |ws, _| {
                                                ws.timeline_slot(this.target)?
                                                    .session
                                                    .frames
                                                    .iter()
                                                    .find(|frame| {
                                                        end_ns >= frame.start_ns
                                                            && end_ns < frame.end_ns
                                                    })
                                                    .map(|frame| (frame.start_ns, frame.end_ns))
                                            })
                                        else {
                                            return;
                                        };
                                        if let Some((start_ns, end_ns)) = frame_range {
                                            let ws = this.workspace.clone();
                                            let target = this.target;
                                            cx.defer(move |cx| {
                                                let _ = ws.update(cx, |ws, cx| {
                                                    ws.focus_timeline_frame(
                                                        target,
                                                        (start_ns, end_ns),
                                                        cx,
                                                    )
                                                });
                                            });
                                        }
                                    }
                                    this.viewport_changed(cx);
                                }
                                FrameStripDrag::Brush {
                                    anchor_ns,
                                    current_ns,
                                } => {
                                    let drag_px = (anchor_ns.abs_diff(current_ns) as f64
                                        / world_dur
                                        * width as f64)
                                        .abs();
                                    if drag_px > 4.0 {
                                        let lo = anchor_ns.min(current_ns);
                                        let hi =
                                            anchor_ns.max(current_ns).max(lo.saturating_add(1));
                                        this.viewport.focus_range(lo, hi, 0.02);
                                        this.viewport_changed(cx);
                                        return;
                                    }
                                    let ratio = (f32::from(event.position.x - bounds.origin.x)
                                        / width)
                                        .clamp(0.0, 1.0);
                                    let target_ns = this.viewport.world_start()
                                        + (ratio as f64 * world_dur) as u64;
                                    let Ok(frame_range) = this.workspace.read_with(cx, |ws, _| {
                                        let frames = &ws.timeline_slot(this.target)?.session.frames;
                                        frames
                                            .iter()
                                            .find(|frame| {
                                                target_ns >= frame.start_ns
                                                    && target_ns < frame.end_ns
                                            })
                                            .or_else(|| {
                                                frames.iter().min_by_key(|frame| {
                                                    let mid = frame.start_ns / 2 + frame.end_ns / 2;
                                                    mid.abs_diff(target_ns)
                                                })
                                            })
                                            .map(|frame| (frame.start_ns, frame.end_ns))
                                    }) else {
                                        return;
                                    };
                                    if let Some((start_ns, end_ns)) = frame_range {
                                        let ws = this.workspace.clone();
                                        let target = this.target;
                                        cx.defer(move |cx| {
                                            let _ = ws.update(cx, |ws, cx| {
                                                ws.focus_timeline_frame(
                                                    target,
                                                    (start_ns, end_ns),
                                                    cx,
                                                )
                                            });
                                        });
                                        this.viewport_changed(cx);
                                    }
                                }
                            }
                        }),
                    )
                    .child(
                        canvas(
                            move |view_bounds, _, _| {
                                bounds_cell.set(Some(view_bounds));
                            },
                            move |view_bounds, _, window, cx| {
                                let left = view_bounds.origin.x;
                                let top = view_bounds.origin.y;
                                let width = f32::from(view_bounds.size.width).max(1.0);
                                let height = f32::from(view_bounds.size.height).max(1.0);
                                let pad_y = if compact { 2. } else { 4. };
                                let usable_h = (height - pad_y * 2.0).max(4.0);

                                for (x0, x1, h_ratio, color) in bars.iter() {
                                    let bx = x0 * width;
                                    let bw = ((x1 - x0) * width - 1.0).max(1.5);
                                    let bh = (h_ratio * usable_h).max(2.0);
                                    let by = height - pad_y - bh;
                                    window.paint_quad(fill(
                                        bounds(
                                            point(left + px(bx), top + px(by)),
                                            size(px(bw), px(bh)),
                                        ),
                                        *color,
                                    ));
                                    if *h_ratio > budget_ratio {
                                        window.paint_quad(fill(
                                            bounds(
                                                point(left + px(bx), top + px(by)),
                                                size(px(bw), px(1.)),
                                            ),
                                            budget_ink,
                                        ));
                                    }
                                }

                                // Subtle dimming outside the visible viewport window when zoomed
                                if is_zoomed {
                                    let vx0 = (vis_left_ratio * width).clamp(0.0, width);
                                    let vx1 = (vis_right_ratio * width).clamp(vx0, width);
                                    let vw = (vx1 - vx0).max(4.0);
                                    let rx = (vx0 + vw).min(width);
                                    if vx0 > 0.5 {
                                        window.paint_quad(fill(
                                            bounds(point(left, top), size(px(vx0), px(height))),
                                            dim_overlay,
                                        ));
                                    }
                                    if rx < width - 0.5 {
                                        window.paint_quad(fill(
                                            bounds(
                                                point(left + px(rx), top),
                                                size(px(width - rx), px(height)),
                                            ),
                                            dim_overlay,
                                        ));
                                    }
                                    window.paint_quad(fill(
                                        bounds(
                                            point(left + px(vx0), top),
                                            size(px(2.0), px(height)),
                                        ),
                                        viewport_edge,
                                    ));
                                    window.paint_quad(fill(
                                        bounds(
                                            point(left + px((rx - 2.0).max(vx0)), top),
                                            size(px(2.0), px(height)),
                                        ),
                                        viewport_edge,
                                    ));
                                }

                                // Target FPS budget reference line
                                let budget_y = height - pad_y - budget_ratio * usable_h;
                                window.paint_quad(fill(
                                    bounds(
                                        point(left, top + px(budget_y)),
                                        size(px(width), px(1.)),
                                    ),
                                    budget_line_color,
                                ));

                                // Pill-backed budget label clamped safely inside strip bounds
                                let font = Font {
                                    family: mono_font.clone(),
                                    weight: FontWeight::SEMIBOLD,
                                    ..Font::default()
                                };
                                let run = TextRun {
                                    len: budget_label.len(),
                                    font,
                                    color: budget_ink,
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                };
                                let shaped = window.text_system().shape_line(
                                    SharedString::from(budget_label.clone()),
                                    px(9.5),
                                    &[run],
                                    None,
                                );
                                let pill_w = f32::from(shaped.width) + 8.0;
                                let pill_h = 13.0_f32;
                                let label_x = (width - pill_w - 6.0).max(2.0);
                                let raw_y = if budget_y < pill_h + 4.0 {
                                    budget_y + 2.0
                                } else {
                                    budget_y - pill_h - 2.0
                                };
                                let pill_y = raw_y.clamp(2.0, (height - pill_h - 2.0).max(2.0));
                                window.paint_quad(fill(
                                    bounds(
                                        point(left + px(label_x - 1.0), top + px(pill_y - 1.0)),
                                        size(px(pill_w + 2.0), px(pill_h + 2.0)),
                                    ),
                                    label_pill_border,
                                ));
                                window.paint_quad(fill(
                                    bounds(
                                        point(left + px(label_x), top + px(pill_y)),
                                        size(px(pill_w), px(pill_h)),
                                    ),
                                    label_pill_bg,
                                ));
                                let _ = shaped.paint(
                                    point(left + px(label_x + 4.0), top + px(pill_y + 0.5)),
                                    px(12.0),
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );

                                // Active drag-brush range overlay
                                if let Some((b0, b1)) = brush_ratios {
                                    let bx0 = (b0 * width).clamp(0.0, width);
                                    let bx1 = (b1 * width).clamp(bx0, width);
                                    if bx1 - bx0 > 2.0 {
                                        window.paint_quad(fill(
                                            bounds(
                                                point(left + px(bx0), top),
                                                size(px(bx1 - bx0), px(height)),
                                            ),
                                            brush_fill,
                                        ));
                                    }
                                }
                            },
                        )
                        .size_full(),
                    ),
            )
            // Docked timeline action cluster (replaces redundant 30px top control bar)
            .child(
                div()
                    .h_full()
                    .px_1p5()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .bg(theme.sidebar)
                    .border_l_1()
                    .border_color(theme.border)
                    .when(!self.hidden_tracks.is_empty(), |this| {
                        let hidden_count = self.hidden_tracks.len();
                        this.child(
                            Button::new("timeline-restore-hidden")
                                .ghost()
                                .xsmall()
                                .label(tf!("ui.timeline.hidden", hidden_count = hidden_count))
                                .tooltip(t!("ui.timeline.restore_all_hidden_tracks"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.restore_hidden_tracks(cx);
                                })),
                        )
                    })
                    .when(!session.flows.is_empty(), |this| {
                        this.child(
                            div()
                                .id("timeline-toggle-flows")
                                .h(px(22.))
                                .px_1p5()
                                .flex()
                                .items_center()
                                .rounded(theme.radius)
                                .border_1()
                                .border_color(if self.flow_mode != super::FlowMode::Off {
                                    theme.primary.opacity(0.65)
                                } else {
                                    theme.border
                                })
                                .bg(if self.flow_mode != super::FlowMode::Off {
                                    theme.selection
                                } else {
                                    theme.group_box
                                })
                                .text_size(px(10.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if self.flow_mode != super::FlowMode::Off {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                })
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_flows(cx);
                                }))
                                .child(self.flow_mode.label()),
                        )
                    })
                    .when(!gpu_bubbles.bubbles.is_empty(), |this| {
                        this.child(
                            div()
                                .id("timeline-toggle-bubbles")
                                .h(px(22.))
                                .px_1p5()
                                .flex()
                                .items_center()
                                .rounded(theme.radius)
                                .border_1()
                                .border_color(if self.show_bubbles {
                                    theme.warning.opacity(0.75)
                                } else {
                                    theme.border
                                })
                                .bg(if self.show_bubbles {
                                    theme.warning.opacity(0.16)
                                } else {
                                    theme.group_box
                                })
                                .text_size(px(10.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if self.show_bubbles {
                                    theme.warning
                                } else {
                                    theme.muted_foreground
                                })
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_bubbles(cx);
                                }))
                                .child(t!("ui.timeline.gaps")),
                        )
                    })
                    .when(!collapse_ids.is_empty(), |this| {
                        let ids = collapse_ids.clone();
                        this.child(
                            Button::new("timeline-toggle-collapse-all")
                                .ghost()
                                .compact()
                                .when(compact, |b| b.small())
                                .icon(IconName::Layers)
                                .tooltip(if any_expanded {
                                    t!("ui.timeline.collapse_all_nested_depths")
                                } else {
                                    t!("ui.timeline.expand_all_nested_depths")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_all_tracks(ids.clone(), cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("timeline-zoom-out")
                            .ghost()
                            .compact()
                            .when(compact, |b| b.small())
                            .icon(IconName::ZoomOut)
                            .tooltip(t!("ui.timeline.zoom_out_s_ctrl"))
                            .on_click(cx.listener(|this, _, _, cx| this.zoom(1.4, cx))),
                    )
                    .child(
                        Button::new("timeline-zoom-in")
                            .ghost()
                            .compact()
                            .when(compact, |b| b.small())
                            .icon(IconName::ZoomIn)
                            .tooltip(t!("ui.timeline.zoom_in_w_ctrl"))
                            .on_click(cx.listener(|this, _, _, cx| this.zoom(0.7, cx))),
                    )
                    .child(
                        Button::new("timeline-zoom-reset")
                            .ghost()
                            .compact()
                            .when(compact, |b| b.small())
                            .icon(IconName::Maximize2)
                            .tooltip(t!("ui.timeline.fit_full_range_f_ctrl_0"))
                            .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
                    ),
            )
    }
}
