use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::theme::{ActiveTheme, Theme};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::{
    App, Context, Div, FontWeight, IntoElement, Pixels, RenderOnce, Window, div, prelude::*, px,
};
use insights_i18n::t;
use insights_model::TrackDomain;

use super::super::TimelinePanel;
use super::{LaneRowKind, LanesParams, ROW_PITCH, RowPlan};
use crate::style;

fn track_name(
    name: &str,
    weight: FontWeight,
    domain: Option<&'static str>,
) -> impl IntoElement + use<> {
    let name = gpui_kit::SharedString::from(name.to_owned());
    div()
        .id("track-name")
        .min_w_0()
        .flex_1()
        .text_xs()
        .font_weight(weight)
        .text_ellipsis_middle()
        .overflow_hidden()
        .whitespace_nowrap()
        .child(name.clone())
        .tooltip(move |window, cx| {
            let text = domain.map_or_else(|| name.clone(), |d| format!("{name} · {d}").into());
            style::tooltip(text, cx.theme())
                .max_w(px(440.))
                .build(window, cx)
        })
}

/// Only wide gutters reserve the full width of the actions at rest. In a
/// narrow gutter shrink the name before revealing the buttons.
#[derive(IntoElement)]
struct TrackActions {
    compact: bool,
    pinned: bool,
    badge: Div,
    pin: Button,
    hide: Button,
}

impl RenderOnce for TrackActions {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window.use_keyed_state("track-actions", cx, |_, cx| cx.focus_handle());
        let focus = focus.read(cx);
        let focused = focus.contains_focused(window, cx);
        div()
            .id("lane-controls")
            .relative()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(ROW_PITCH - 2.))
            .w(px(2. * ROW_PITCH))
            .when(self.compact && !focused, |el| {
                el.w(px(if self.pinned { 14. } else { 0. }))
                    .group_hover("track", |s| s.w(px(2. * ROW_PITCH)))
            })
            .track_focus(focus)
            .when(!focused, |el| {
                el.child(
                    self.badge
                        .absolute()
                        .right_0()
                        .group_hover("track", |s| s.invisible()),
                )
            })
            .child(
                div()
                    .absolute()
                    .right_0()
                    .flex()
                    .when(!focused, |el| {
                        el.opacity(0.).group_hover("track", |s| s.opacity(1.))
                    })
                    .child(self.pin)
                    .child(self.hide),
            )
    }
}

impl TimelinePanel {
    pub(super) fn track_label_column(
        &self,
        params: &LanesParams<'_>,
        theme: &Theme,
        content_height: Pixels,
        top_spacer_h: Pixels,
        bottom_spacer_h: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let session = params.session;
        let row_plan = params.row_plan;
        let rows = params.rows;
        let label_width = params.view.label_width;
        let compact = label_width < 158.;
        let dark = theme.is_dark();
        div()
            .w(px(label_width))
            .h(content_height)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(div().h(top_spacer_h).flex_shrink_0())
            .children(rows.iter().enumerate().map(|(idx, row)| {
                let track_id = row.track_id;
                match &row.kind {
                    LaneRowKind::ProcessGroup {
                        pid,
                        child_count,
                        collapsed,
                    } => {
                        let is_collapsed = *collapsed;
                        div()
                            .id(("process-row", track_id as usize))
                            .h(px(ROW_PITCH))
                            .flex_shrink_0()
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .bg(theme.tab_bar)
                            .when(row.row_index > 0, |this| {
                                this.border_t_1().border_color(theme.border)
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_group_collapse(track_id, cx);
                            }))
                            .text_color(theme.foreground)
                            .child(style::DisclosureIcon::new(
                                (track_id as usize, "process-disclosure"),
                                !is_collapsed,
                            ))
                            .child(track_name(&row.track_name, FontWeight::SEMIBOLD, None))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(px(10.))
                                    .text_color(theme.muted_foreground)
                                    .child(format!("PID {pid} · {child_count}")),
                            )
                            .into_any_element()
                    }
                    LaneRowKind::Lane {
                        is_gpu,
                        depth,
                        track_depth_count,
                        has_children,
                        collapsed,
                        indented,
                        pinned,
                        is_track_start,
                        ..
                    } => {
                        let is_gpu = *is_gpu;
                        let domain = match row_plan[row.row_index] {
                            RowPlan::Lane { track_index, .. } => {
                                session.tracks[track_index].domain()
                            }
                            _ => TrackDomain::Other,
                        };
                        let is_root = *depth == 0;
                        let has_children = *has_children;
                        let collapsed = *collapsed;
                        let indented = *indented;
                        let pinned = *pinned;
                        let show_sep = *is_track_start && row.row_index > 0;
                        let domain_transition = is_root
                            && idx > 0
                            && rows.get(idx - 1).is_some_and(|prev| {
                                matches!(
                                    prev.kind,
                                    LaneRowKind::Lane {
                                        is_gpu: prev_gpu,
                                        ..
                                    } if prev_gpu != is_gpu
                                )
                            });
                        let domain_name = if domain == TrackDomain::Other {
                            "SYS"
                        } else if is_gpu {
                            "GPU"
                        } else {
                            "CPU"
                        };
                        let accent_color = crate::palette::domain_ink(theme, domain);
                        let badge_bg = accent_color.opacity(if dark { 0.16 } else { 0.12 });
                        let collapsed_extra = track_depth_count.saturating_sub(1);
                        let left_pad = if indented { 16.0 } else { 8.0 };

                        div()
                            .id(format!("track-row-{track_id}-{depth}"))
                            .group("track")
                            .relative()
                            .h(px(ROW_PITCH))
                            .flex_shrink_0()
                            .pl(px(left_pad))
                            .pr_1()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .text_color(theme.foreground)
                            .when(domain_transition, |this| {
                                this.border_t_2().border_color(theme.border)
                            })
                            .when(show_sep && !domain_transition, |this| {
                                this.border_t_1().border_color(theme.border)
                            })
                            .when(pinned, |this| {
                                this.bg(theme.cyan.opacity(if dark { 0.07 } else { 0.06 }))
                            })
                            .when(!pinned && is_gpu, |this| {
                                this.bg(theme.cyan.opacity(if dark { 0.035 } else { 0.04 }))
                            })
                            .when(
                                !pinned && !is_gpu && !is_root && row.row_index % 2 == 1,
                                |this| this.bg(theme.background.opacity(0.25)),
                            )
                            .when(is_root && has_children, |this| {
                                this.cursor_pointer()
                                    .hover(|style| style.bg(theme.accent))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_track_collapse(track_id, cx);
                                    }))
                            })
                            // 2.5px left domain accent bar spanning the full track group
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .bottom_0()
                                    .w(px(2.5))
                                    .bg(accent_color.opacity(if is_root { 0.9 } else { 0.45 })),
                            )
                            .when(is_root, |this| {
                                let pin = if pinned {
                                    t!("ui.timeline.unpin_track")
                                } else {
                                    t!("ui.timeline.pin_track")
                                };
                                let action = |id: &'static str, label: &'static str| {
                                    Button::new((id, track_id as usize))
                                        .ghost()
                                        .xsmall()
                                        .w(px(ROW_PITCH))
                                        .h(px(ROW_PITCH - 2.))
                                        .p_0()
                                        .accessibility_label(format!(
                                            "{label} · {}",
                                            row.track_name
                                        ))
                                        .tooltip(label)
                                };
                                this.when(has_children, |el| {
                                    el.child(style::DisclosureIcon::new(
                                        (track_id as usize, "track-disclosure"),
                                        !collapsed,
                                    ))
                                })
                                .child(track_name(
                                    &row.track_name,
                                    FontWeight::MEDIUM,
                                    compact.then_some(domain_name),
                                ))
                                .when(collapsed && collapsed_extra > 0, |el| {
                                    el.child(
                                        div()
                                            .font_family(theme.mono_font_family.clone())
                                            .text_size(px(10.))
                                            .text_color(theme.muted_foreground)
                                            .child(format!("+{collapsed_extra}")),
                                    )
                                })
                                .child(TrackActions {
                                    compact,
                                    pinned,
                                    pin: action("track-pin", pin)
                                        .toggled(pinned)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_pin_track(track_id, cx);
                                        }))
                                        .child(
                                            Icon::new(if pinned {
                                                IconName::PinOff
                                            } else {
                                                IconName::Pin
                                            })
                                            .size_3()
                                            .text_color(if pinned {
                                                theme.primary
                                            } else {
                                                theme.muted_foreground
                                            }),
                                        ),
                                    hide: action("track-hide", t!("ui.timeline.hide_track"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.hide_track(track_id, cx);
                                        }))
                                        .child(
                                            Icon::new(IconName::EyeOff)
                                                .size_3()
                                                .text_color(theme.muted_foreground),
                                        ),
                                    badge: div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .when(pinned, |el| {
                                            el.child(
                                                Icon::new(IconName::Pin)
                                                    .size_3()
                                                    .text_color(theme.primary),
                                            )
                                        })
                                        .when(!compact, |el| {
                                            el.child(
                                                div()
                                                    .px_1()
                                                    .rounded(theme.radius)
                                                    .bg(badge_bg)
                                                    .font_family(theme.mono_font_family.clone())
                                                    .text_size(px(10.))
                                                    .text_color(accent_color)
                                                    .child(domain_name),
                                            )
                                        }),
                                })
                            })
                            .into_any_element()
                    }
                }
            }))
            .child(div().h(bottom_spacer_h).flex_shrink_0())
    }
}
