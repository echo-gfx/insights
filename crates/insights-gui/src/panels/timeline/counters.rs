//! Collapsible counter curve strip aligned directly below the timeline lane axis.

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::theme::Theme;
use gpui_kit::{
    Context, FontWeight, IntoElement, bounds, canvas, div, fill, point, prelude::*, px, size,
};
use insights_i18n::{t, tf};
use insights_model::CounterTrack;
use insights_query::query_counter_lod;

use super::TimelinePanel;
use crate::theme::ColorScale;

const COUNTER_ROW_HEIGHT: f32 = 42.0;
const COUNTER_HEADER_HEIGHT: f32 = 22.0;

pub(super) struct CounterCache {
    key: (u64, u64, u32),
    lods: Vec<std::rc::Rc<insights_query::CounterLodResult>>,
}
pub(super) struct CountersParams<'a> {
    pub theme: &'a Theme,
    pub color_scale: ColorScale,
    pub counters: &'a [CounterTrack],
    pub visible_start: u64,
    pub visible_end: u64,
    pub width_px: u32,
    pub label_width: f32,
    pub crosshair_ns: Option<u64>,
}

impl TimelinePanel {
    pub(super) fn counters(
        &self,
        params: CountersParams<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let CountersParams {
            theme,
            counters,
            color_scale,
            visible_start,
            visible_end,
            width_px,
            label_width,
            crosshair_ns,
        } = params;
        let dark = theme.is_dark();
        let collapsed = self.counters_collapsed;
        let offset = self.viewport.project(visible_start as i128);
        let crosshair_x = self.viewport.crosshair();
        let accent = theme.muted_foreground;
        let grid_color = theme.border.opacity(if dark { 0.4 } else { 0.65 });
        let crosshair_color = theme.cyan.opacity(0.85);
        let badge_bg = accent.opacity(if dark { 0.16 } else { 0.12 });

        let header = div()
            .id("timeline-counters-header")
            .h(px(COUNTER_HEADER_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .bg(theme.sidebar)
            .border_t_1()
            .border_color(theme.border)
            .cursor_pointer()
            .hover(|s| s.bg(theme.accent))
            .on_click(cx.listener(|this, _, _, cx| {
                this.counters_collapsed = !this.counters_collapsed;
                cx.notify();
            }))
            .child(
                div()
                    .w(px(label_width))
                    .h_full()
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(
                        Icon::new(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size_3()
                        .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(tf!("ui.timeline.counters", v = counters.len())),
                    ),
            )
            .child(div().flex_1().h_full());

        let body = (!collapsed).then(|| {
            let key = (visible_start, visible_end, width_px);
            let mut cache = self.counter_cache.borrow_mut();
            if cache.as_ref().is_none_or(|c| c.key != key) {
                let lods = counters
                    .iter()
                    .map(|counter| {
                        std::rc::Rc::new(query_counter_lod(
                            counter,
                            visible_start,
                            visible_end,
                            width_px,
                        ))
                    })
                    .collect();
                *cache = Some(CounterCache { key, lods });
            }
            let rows = counters.iter().enumerate().map(|(idx, counter)| {
                let lod = cache.as_ref().unwrap().lods[idx].clone();
                let readout_value = crosshair_ns
                    .and_then(|ts| {
                        lod.buckets
                            .iter()
                            .min_by_key(|b| b.timestamp_ns.abs_diff(ts))
                            .map(|b| b.last_value)
                    })
                    .unwrap_or(lod.visible_max);
                let unit_suffix = counter
                    .unit
                    .as_deref()
                    .filter(|u| !u.is_empty())
                    .map(|u| format!(" {u}"))
                    .unwrap_or_default();
                let readout_text = if lod.buckets.is_empty() {
                    "—".to_owned()
                } else {
                    format!("{}{unit_suffix}", format_counter_value(readout_value))
                };
                let max_val = lod.visible_max.max(lod.track_max);
                let min_val = 0.0_f64.min(lod.visible_min.min(lod.track_min));
                let span = (max_val - min_val).max(1e-9);
                let track_span = lod.track_max - lod.track_min;

                div()
                    .id(format!("counter-row-{idx}"))
                    .h(px(COUNTER_ROW_HEIGHT))
                    .w_full()
                    .flex()
                    .border_t_1()
                    .border_color(theme.table_row_border)
                    .bg(theme.background)
                    .child(
                        div()
                            .w(px(label_width))
                            .h_full()
                            .flex_shrink_0()
                            .pl(px(8.))
                            .pr_2()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap_0p5()
                            .bg(theme.sidebar)
                            .border_r_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px_1()
                                            .rounded(theme.radius)
                                            .bg(badge_bg)
                                            .font_family(theme.mono_font_family.clone())
                                            .text_size(px(9.))
                                            .text_color(accent)
                                            .child(t!("ui.timeline.cnt")),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .text_ellipsis()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(counter.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(readout_text),
                            ),
                    )
                    .child(
                        div().flex_1().h_full().overflow_hidden().child(
                            canvas(
                                |_, _, _| {},
                                move |view_bounds, _, window, _| {
                                    let left = view_bounds.origin.x;
                                    let top = view_bounds.origin.y;
                                    let width = view_bounds.size.width;
                                    let height = f32::from(view_bounds.size.height);
                                    let baseline_y = top + px(height - 1.0);

                                    // Midline guide
                                    window.paint_quad(fill(
                                        bounds(
                                            point(left, top + px(height * 0.5)),
                                            size(width, px(1.)),
                                        ),
                                        grid_color.opacity(0.35),
                                    ));

                                    let usable_h = (height - 6.0).max(4.0);
                                    for bucket in &lod.buckets {
                                        let norm_max = ((bucket.max_value - min_val) / span)
                                            .clamp(0.0, 1.0)
                                            as f32;
                                        // Keep the same value the same color at every zoom level.
                                        let ratio = if track_span > 0. {
                                            ((bucket.max_value - lod.track_min) / track_span) as f32
                                        } else {
                                            0.5
                                        };
                                        let swatch = color_scale.sample(ratio);
                                        let bar_h = (norm_max * usable_h).max(1.0);
                                        let bar_w = (bucket.x_end - bucket.x_start).max(1.5);
                                        let bar_y = baseline_y - px(bar_h);
                                        window.paint_quad(fill(
                                            bounds(
                                                point(left + px(offset + bucket.x_start), bar_y),
                                                size(px(bar_w), px(bar_h)),
                                            ),
                                            swatch.fill.opacity(0.32),
                                        ));
                                        window.paint_quad(fill(
                                            bounds(
                                                point(left + px(offset + bucket.x_start), bar_y),
                                                size(px(bar_w), px(1.5)),
                                            ),
                                            swatch.stroke(dark),
                                        ));
                                    }

                                    if let Some(x) = crosshair_x {
                                        window.paint_quad(fill(
                                            bounds(
                                                point(left + px(x), top),
                                                size(px(1.), px(height)),
                                            ),
                                            crosshair_color,
                                        ));
                                    }
                                },
                            )
                            .size_full(),
                        ),
                    )
            });

            div()
                .id("timeline-counters-body")
                .flex_shrink_0()
                .max_h(px(if self.side.is_some() { 68. } else { 126. }))
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .children(rows)
        });

        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(header)
            .when_some(body, |this, b| this.child(b))
    }
}

fn format_counter_value(value: f64) -> String {
    let abs = value.abs();
    if abs >= 1_000_000.0 {
        format!("{:.2}M", value / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format!("{:.1}k", value / 1_000.0)
    } else if abs.fract() < 0.01 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}
