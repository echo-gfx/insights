//! Collapsible counter curve strip aligned directly below the timeline lane axis.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::theme::{ActiveTheme, Theme};
use gpui_kit::{
    Context, FontWeight, IntoElement, bounds, canvas, div, fill, point, prelude::*, px, relative,
    size,
};
use insights_i18n::{t, tf};
use insights_model::CounterTrack;
use insights_query::{CounterLodResult, query_counter_lod};

use super::{TimelinePanel, TimelineViewport};
use crate::style;

const COUNTER_ROW_HEIGHT: f32 = 42.0;
const COUNTER_HEADER_HEIGHT: f32 = 22.0;

pub(super) struct CounterCache {
    key: (u64, u64, u32),
    lods: Vec<std::rc::Rc<CounterLodResult>>,
}
pub(super) struct CountersParams<'a> {
    pub theme: &'a Theme,
    pub counters: &'a [CounterTrack],
    pub visible_start: u64,
    pub visible_end: u64,
    pub width_px: u32,
    pub label_width: f32,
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
            visible_start,
            visible_end,
            width_px,
            label_width,
        } = params;
        let dark = theme.is_dark();
        let collapsed = self.counters_collapsed;
        let offset = self.viewport.project(visible_start as i128);
        let right = self.viewport.project(visible_end as i128);
        let crosshair_x = self.viewport.crosshair();
        let accent = theme.cyan;
        let fill_color = accent.opacity(if dark { 0.24 } else { 0.20 });
        let edge_color = accent.opacity(if dark { 0.92 } else { 0.85 });
        let grid_color = theme.border.opacity(if dark { 0.4 } else { 0.65 });
        let crosshair_color = theme.foreground.opacity(0.8);
        let badge_bg = accent.opacity(if dark { 0.16 } else { 0.12 });

        let title = tf!("ui.timeline.counters", v = counters.len());
        let header = Button::new("timeline-counters-header")
            .ghost()
            .p_0()
            .rounded(px(0.))
            .w_full()
            .h(px(COUNTER_HEADER_HEIGHT))
            .aria_expanded(!collapsed)
            .accessibility_label(title.clone())
            .bg(theme.sidebar)
            .border_t_1()
            .border_color(theme.border)
            .on_click(cx.listener(|this, _, _, cx| {
                this.counters_collapsed = !this.counters_collapsed;
                cx.notify();
            }))
            .child(
                div().w_full().h_full().flex().child(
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
                        .child(style::DisclosureIcon::new(
                            ("timeline-counters", "disclosure"),
                            !collapsed,
                        ))
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted_foreground)
                                .child(title),
                        ),
                ),
            );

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
                let name = gpui_kit::SharedString::from(counter.name.clone());
                let lod = cache.as_ref().unwrap().lods[idx].clone();
                let readout_text = counter_readout(counter, &lod, self.viewport)
                    .map(|value| format_readout(value, counter.unit.as_deref()))
                    .unwrap_or_else(|| "—".to_owned());
                let max_val = lod.visible_max.max(lod.track_max);
                let min_val = 0.0_f64.min(lod.visible_min.min(lod.track_min));
                let span = (max_val - min_val).max(1e-9);

                div()
                    .id(format!("counter-row-{idx}"))
                    .h(px(COUNTER_ROW_HEIGHT))
                    .flex_shrink_0()
                    .w_full()
                    .flex()
                    .border_t_1()
                    .border_color(theme.table_row_border)
                    .bg(theme.background)
                    .child(
                        div()
                            .id("counter-name")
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
                            .tooltip({
                                let name = name.clone();
                                move |window, cx| {
                                    style::tooltip(name.clone(), cx.theme())
                                        .max_w(px(440.))
                                        .build(window, cx)
                                }
                            })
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
                                            .text_ellipsis_middle()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(name),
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
                                        let bar_h = (norm_max * usable_h).max(1.0);
                                        // A final observation 1 ns before the end can round
                                        // to the right edge. Keep its bar in the recording.
                                        let bar_w = (bucket.x_end - bucket.x_start)
                                            .max(1.5)
                                            .min((right - offset).max(1.));
                                        let bar_x = left
                                            + px((offset + bucket.x_start)
                                                .min(right - bar_w)
                                                .max(0.));
                                        let bar_y = baseline_y - px(bar_h);
                                        window.paint_quad(fill(
                                            bounds(point(bar_x, bar_y), size(px(bar_w), px(bar_h))),
                                            fill_color,
                                        ));
                                        window.paint_quad(fill(
                                            bounds(point(bar_x, bar_y), size(px(bar_w), px(1.5))),
                                            edge_color,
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
                .min_h_0()
                .max_h(px(if self.compact { 68. } else { 126. }))
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .children(rows)
        });

        div()
            // Keep room for the tracks even when a dock is resized independently.
            .max_h(relative(if self.compact { 0.39 } else { 0.30 }))
            .min_h(px(COUNTER_HEADER_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(header)
            .when_some(body, |this, b| this.child(b))
    }
}

/// Show the visible peak at rest, and the closest actual observation while
/// inspecting a time. A linked cursor outside this source has no reading.
fn counter_readout(
    counter: &CounterTrack,
    lod: &CounterLodResult,
    view: TimelineViewport,
) -> Option<f64> {
    if lod.buckets.is_empty() {
        return None;
    }
    if view.crosshair().is_none() {
        return Some(lod.visible_max);
    }
    let ts = view.local_crosshair()?;
    let (lo, hi) = view.visible_range();
    let range = counter.sample_range(lo, hi);
    let timestamps = &counter.timestamps()[range.clone()];
    let values = &counter.values()[range];
    let after = timestamps.partition_point(|&t| t <= ts);
    let start = after.saturating_sub(1);
    timestamps[start..]
        .iter()
        .zip(values[start..].iter())
        .take(2)
        .min_by_key(|&(&t, _)| t.abs_diff(ts))
        .map(|(_, &v)| v)
}

fn format_readout(value: f64, unit: Option<&str>) -> String {
    match unit {
        Some("fraction") => format!("{:.2}%", value * 100.),
        Some(unit) if !unit.is_empty() => format!("{} {unit}", format_counter_value(value)),
        _ => format_counter_value(value),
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

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::CounterSample;

    #[test]
    fn linked_cursor_distinguishes_an_empty_margin_from_an_idle_readout() {
        let counter = CounterTrack::new(
            "JVM user CPU".into(),
            Some("fraction".into()),
            vec![
                CounterSample {
                    timestamp_ns: 0,
                    value: 0.25,
                },
                CounterSample {
                    timestamp_ns: 3,
                    value: 0.75,
                },
                CounterSample {
                    timestamp_ns: 99,
                    value: 0.05,
                },
            ],
        );
        let mut view = TimelineViewport::new(0, 100, 20.);
        view.set_limits(Some((-50, 150)));
        view.reset();
        let lod = query_counter_lod(&counter, 0, 100, 10);
        assert_eq!(lod.buckets.len(), 2);
        assert_eq!(counter_readout(&counter, &lod, view), Some(0.75));
        for (x, expected) in [
            (4., None),
            (5., Some(0.25)),
            (5.3, Some(0.75)),
            (14.9, Some(0.05)),
            (15., None),
            (18., None),
        ] {
            view.set_crosshair(Some(x));
            assert_eq!(counter_readout(&counter, &lod, view), expected, "x = {x}");
        }
        assert_eq!(format_readout(0.0578, counter.unit.as_deref()), "5.78%");
        assert_eq!(format_readout(57., Some("MHz")), "57 MHz");
    }
}
