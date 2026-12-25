use gpui_kit::{
    AnyElement, Context, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, ScrollEvent, canvas, div, prelude::*,
};

use super::super::TimelinePanel;
use super::paint::{LanePaintData, paint_lane_canvas};
use super::{DragMode, ROW_PITCH};

impl TimelinePanel {
    pub(super) fn lane_area(
        &self,
        content_height: Pixels,
        wheel_zoom: bool,
        paint_data: LanePaintData,
        tooltip_el: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let bounds_cell = self.lane_bounds.clone();
        let panel = cx.entity_id();
        div()
            .id("timeline-lanes")
            .relative()
            .flex_1()
            .h(content_height)
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(bounds) = this.lane_bounds.get() else {
                    return;
                };
                let x = f32::from(event.position.x - bounds.origin.x);
                let y = f32::from(event.position.y - bounds.origin.y);
                this.viewport.set_crosshair(Some(x));
                let mut activate = false;
                match this.drag {
                    Some(DragMode::Pan {
                        anchor_x,
                        initial_vis_start,
                        moved,
                    }) => {
                        if event.pressed_button.is_none() {
                            this.drag = None;
                        } else {
                            let dx = x - anchor_x;
                            let next_moved = moved || dx.abs() > 2.0;
                            if next_moved {
                                let width = f32::from(bounds.size.width).max(1.0) as f64;
                                let vis_dur = this.viewport.visible_duration();
                                let shift = (-dx as f64 / width * vis_dur as f64).round() as i128;
                                let next_start = initial_vis_start + shift;
                                this.viewport
                                    .set_axis(next_start, next_start + vis_dur as i128);
                                this.drag = Some(DragMode::Pan {
                                    anchor_x,
                                    initial_vis_start,
                                    moved: true,
                                });
                            }
                            this.hovered = None;
                            activate = true;
                        }
                    }
                    Some(DragMode::Measure { anchor_ns }) => {
                        let current_ns = this.viewport.timestamp_at(x);
                        this.viewport
                            .set_measure_range(Some((anchor_ns, current_ns)));
                        this.hovered = None;
                        activate = true;
                    }
                    None => {
                        let row = (y / ROW_PITCH).floor().max(0.0) as usize;
                        let width = f32::from(bounds.size.width).max(1.0) as u32;
                        let hovered = this
                            .workspace
                            .read_with(cx, |ws, _| {
                                this.hit_test_at(
                                    &ws.slot(this.side).session,
                                    &ws.slot(this.side).gpu_bubbles,
                                    row,
                                    x,
                                    y,
                                    width,
                                )
                                .map(|(_, info)| info)
                            })
                            .ok()
                            .flatten();
                        this.hovered = hovered;
                    }
                }
                if activate {
                    this.viewport_changed(cx);
                } else {
                    this.viewport_hover_changed(cx);
                }
            }))
            .on_hover(cx.listener(|this, hovered, _, cx| {
                if !*hovered {
                    this.viewport.set_crosshair(None);
                    if matches!(this.drag.take(), Some(DragMode::Measure { .. }))
                        && this.side.is_none()
                    {
                        let range = this.viewport.measure_range();
                        let ws = this.workspace.clone();
                        cx.defer(move |cx| {
                            let _ = ws.update(cx, |ws, cx| ws.set_active_time_range(range, cx));
                        });
                    }
                    this.hovered = None;
                    this.viewport_hover_changed(cx);
                }
            }))
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                let (dx, dy) = match event.delta {
                    gpui_kit::ScrollDelta::Pixels(point) => {
                        (f32::from(point.x), f32::from(point.y))
                    }
                    gpui_kit::ScrollDelta::Lines(point) => (point.x * 40.0, point.y * 40.0),
                };
                if dx.abs() > dy.abs() && dx.abs() > 0.5 {
                    this.viewport.pan_pixels(-dx);
                    this.hovered = None;
                    cx.stop_propagation();
                    this.viewport_changed(cx);
                } else if dy != 0.0
                    && (event.modifiers.control || (wheel_zoom && !event.modifiers.shift))
                {
                    let anchor = this
                        .lane_bounds
                        .get()
                        .map(|bounds| f32::from(event.position.x - bounds.origin.x));
                    let factor = if dy < 0.0 { 0.84 } else { 1.18 };
                    if let Some(x) = anchor {
                        this.viewport
                            .zoom_at_ratio((x / this.viewport.width_px()) as f64, factor);
                    } else {
                        this.viewport.zoom_centered(factor);
                    }
                    this.hovered = None;
                    cx.stop_propagation();
                    this.viewport_changed(cx);
                } else if dy != 0.0 && !wheel_zoom && event.modifiers.shift {
                    this.viewport.pan_pixels(-dy);
                    this.hovered = None;
                    cx.stop_propagation();
                    this.viewport_changed(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let Some(bounds) = this.lane_bounds.get() else {
                        return;
                    };
                    let x = f32::from(event.position.x - bounds.origin.x);
                    this.drag = Some(DragMode::Pan {
                        anchor_x: x,
                        initial_vis_start: this.viewport.axis().0,
                        moved: true,
                    });
                    this.viewport_changed(cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.drag = None;
                    this.viewport_changed(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let Some(bounds) = this.lane_bounds.get() else {
                        return;
                    };
                    let x = f32::from(event.position.x - bounds.origin.x);
                    let y = f32::from(event.position.y - bounds.origin.y);
                    this.focus.focus(window, cx);
                    if event.click_count >= 2 && !event.modifiers.shift {
                        this.click_lane(
                            x,
                            y,
                            f32::from(bounds.size.width).max(1.) as u32,
                            true,
                            cx,
                        );
                        this.drag = None;
                        this.viewport_changed(cx);
                        return;
                    }
                    if event.modifiers.shift {
                        let anchor_ns = this.viewport.timestamp_at(x);
                        this.viewport
                            .set_measure_range(Some((anchor_ns, anchor_ns)));
                        this.drag = Some(DragMode::Measure { anchor_ns });
                    } else {
                        this.viewport.set_measure_range(None);
                        if this.side.is_none() {
                            let ws = this.workspace.clone();
                            cx.defer(move |cx| {
                                let _ = ws.update(cx, |ws, cx| ws.set_active_time_range(None, cx));
                            });
                        }
                        this.drag = Some(DragMode::Pan {
                            anchor_x: x,
                            initial_vis_start: this.viewport.axis().0,
                            moved: false,
                        });
                    }
                    this.viewport_changed(cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    match this.drag.take() {
                        Some(DragMode::Measure { .. }) if this.side.is_none() => {
                            let range = this.viewport.measure_range();
                            let ws = this.workspace.clone();
                            cx.defer(move |cx| {
                                let _ = ws.update(cx, |ws, cx| ws.set_active_time_range(range, cx));
                            });
                        }
                        Some(DragMode::Pan { moved: false, .. }) => {
                            let Some(bounds) = this.lane_bounds.get() else {
                                return;
                            };
                            let x = f32::from(event.position.x - bounds.origin.x);
                            let y = f32::from(event.position.y - bounds.origin.y);
                            this.click_lane(
                                x,
                                y,
                                f32::from(bounds.size.width).max(1.) as u32,
                                false,
                                cx,
                            );
                        }
                        _ => {}
                    }
                    this.viewport_changed(cx);
                }),
            )
            .child(
                canvas(
                    move |view_bounds, window, _| {
                        let previous = bounds_cell.replace(Some(view_bounds));
                        if previous.is_none_or(|b| b.size.width != view_bounds.size.width) {
                            window.on_next_frame(move |_, cx| cx.notify(panel));
                        }
                    },
                    move |view_bounds, _, window, cx| {
                        paint_lane_canvas(&paint_data, view_bounds, window, cx);
                    },
                )
                .size_full(),
            )
            .when_some(tooltip_el, |this, el| this.child(el))
    }
}
