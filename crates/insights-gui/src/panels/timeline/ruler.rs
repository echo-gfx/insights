//! Time ruler: "nice" major/minor tick spacing with 0-origin tick and monospace labels.

use gpui_kit::component::theme::Theme;
use gpui_kit::{FontWeight, IntoElement, div, prelude::*, px};
use insights_i18n::t;

use crate::session::format_ruler_tick;
use crate::theme::TimeUnit;
use crate::workspace::TimelineTarget;

use super::TimelinePanel;

/// Smallest "nice" tick spacing (1/2/5 × 10^n ns) that keeps labels readable.
pub(super) fn nice_step(range_ns: u64, width_px: f32) -> u64 {
    let target_px = 88.0f64;
    let raw = (range_ns as f64 * target_px / width_px.max(1.0) as f64).max(1.0);
    let exponent = raw.log10().floor() as i32;
    let base = 10f64.powi(exponent);
    for multiplier in [1.0, 2.0, 5.0, 10.0] {
        let step = base * multiplier;
        if step >= raw {
            return step as u64;
        }
    }
    (base * 10.0) as u64
}

pub(super) struct RulerParams<'a> {
    pub theme: &'a Theme,
    pub ticks: &'a [(i128, f32)],
    pub minor_ticks: &'a [f32],
    pub frame_markers: &'a [(u64, f32)],
    pub step_ns: u64,
    pub origin: i128,
    pub lane_width: f32,
    pub track_count: usize,
    pub label_width: f32,
    pub time_unit: TimeUnit,
}

impl TimelinePanel {
    /// Time ticks and monospace labels aligned with the flamegraph lane column below.
    pub(super) fn ruler(&self, params: RulerParams<'_>) -> impl IntoElement {
        let RulerParams {
            theme,
            ticks,
            minor_ticks,
            frame_markers,
            step_ns,
            origin,
            lane_width,
            track_count,
            label_width,
            time_unit,
        } = params;
        div()
            .flex()
            .items_end()
            .h(px(22.))
            .when(self.compact, |ruler| {
                ruler.max_h(gpui_kit::relative(0.15)).min_h(px(17.))
            })
            .flex_shrink_0()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .w(px(label_width))
                    .h_full()
                    .px_2p5()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(match self.target {
                                TimelineTarget::Compare(0) => t!("ui.timeline.base"),
                                TimelineTarget::Compare(_) => t!("ui.timeline.head"),
                                TimelineTarget::Source(_) => t!("ui.common.tracks"),
                            }),
                    )
                    .child(
                        crate::style::badge(theme, track_count.to_string(), theme.muted_foreground)
                            .max_h(gpui_kit::relative(1.))
                            .font_family(theme.mono_font_family.clone()),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .children(minor_ticks.iter().map(|x| {
                        div()
                            .absolute()
                            .left(px(*x))
                            .bottom(px(0.))
                            .w(px(1.))
                            .h(px(4.))
                            .bg(theme.border.opacity(0.65))
                            .into_any_element()
                    }))
                    .children(ticks.iter().map(|(_, x)| {
                        div()
                            .absolute()
                            .left(px(*x))
                            .bottom(px(0.))
                            .w(px(1.))
                            .h(px(8.))
                            .bg(theme.muted_foreground.opacity(0.55))
                            .into_any_element()
                    }))
                    .children(ticks.iter().filter_map(|(ns, x)| {
                        if *x > lane_width - 42.0 {
                            return None;
                        }
                        Some(
                            div()
                                .absolute()
                                .left(px(*x + 4.))
                                .bottom(px(2.))
                                .font_family(theme.mono_font_family.clone())
                                .text_size(px(10.5))
                                .text_color(theme.muted_foreground)
                                .whitespace_nowrap()
                                .child(signed_tick(*ns, step_ns, time_unit))
                                .into_any_element(),
                        )
                    }))
                    .children(frame_markers.iter().filter_map(|(frame_num, x)| {
                        if *x > lane_width - 36.0
                            || ticks.iter().any(|(_, t)| *x > *t - 36. && *x < *t + 65.)
                        {
                            return None;
                        }
                        Some(
                            div()
                                .absolute()
                                .left(px(*x + 3.))
                                .top(px(1.))
                                .px_1()
                                .rounded(theme.radius)
                                .bg(theme.muted.opacity(0.85))
                                .font_family(theme.mono_font_family.clone())
                                .text_size(px(9.5))
                                .text_color(theme.muted_foreground)
                                .whitespace_nowrap()
                                .child(format!("#{frame_num}"))
                                .into_any_element(),
                        )
                    }))
                    .when_some(self.viewport.crosshair(), |el, x| {
                        let ns = self.viewport.time_on_axis(x) - origin;
                        el.child(
                            div()
                                .absolute()
                                .left(px((x - 35.).clamp(0., (lane_width - 88.).max(0.))))
                                .top(px(1.))
                                .bg(theme.foreground)
                                .text_color(theme.background)
                                .font_family(theme.mono_font_family.clone())
                                .text_size(px(11.))
                                .px_1p5()
                                .rounded(theme.radius)
                                .child(signed_tick(ns, (step_ns / 100).max(1), time_unit)),
                        )
                    }),
            )
    }
}

fn signed_tick(ns: i128, step: u64, unit: TimeUnit) -> String {
    let label = format_ruler_tick(ns.unsigned_abs().min(u64::MAX as u128) as u64, step, unit);
    if ns < 0 { format!("−{label}") } else { label }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_tick_includes_zero_at_full_zoom() {
        let visible_start = 0_u64;
        let step = nice_step(2_000_000_000, 1000.0);
        assert!(step > 0);
        let first_tick = visible_start.div_ceil(step).saturating_mul(step);
        assert_eq!(first_tick, 0);
    }

    #[test]
    fn nice_step_returns_power_of_ten_multiple() {
        let step = nice_step(1_000_000_000, 1000.0);
        assert!(step >= 100_000_000);
        assert!(step <= 500_000_000);
    }
}
