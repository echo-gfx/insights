use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::theme::Theme;
use gpui_kit::{ClickEvent, Context, FontWeight, IntoElement, Pixels, div, prelude::*, px};
use insights_model::TrackDomain;

use super::super::TimelinePanel;
use super::{LaneRowKind, LanesParams, ROW_PITCH, RowPlan};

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
                            .id(format!("proc-group-row-{}", row.row_index))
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
                            .child(
                                Icon::new(if is_collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                })
                                .size_3()
                                .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(row.track_name.clone()),
                            )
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
                        let accent_color = crate::palette::domain_ink(theme, domain);
                        let badge_bg = accent_color.opacity(if dark { 0.16 } else { 0.12 });
                        let collapsed_extra = track_depth_count.saturating_sub(1);
                        let left_pad = if indented { 16.0 } else { 8.0 };

                        div()
                            .id(format!("track-row-{}", row.row_index))
                            .relative()
                            .h(px(ROW_PITCH))
                            .flex_shrink_0()
                            .pl(px(left_pad))
                            .pr_1p5()
                            .flex()
                            .items_center()
                            .gap_1()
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
                                this.child(
                                    div()
                                        .w(px(12.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(has_children, |el| {
                                            el.child(
                                                Icon::new(if collapsed {
                                                    IconName::ChevronRight
                                                } else {
                                                    IconName::ChevronDown
                                                })
                                                .size_3()
                                                .text_color(theme.muted_foreground),
                                            )
                                        }),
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
                                        .child(row.track_name.clone()),
                                )
                                .when(collapsed && collapsed_extra > 0, |el| {
                                    el.child(
                                        div()
                                            .font_family(theme.mono_font_family.clone())
                                            .text_size(px(10.))
                                            .text_color(theme.muted_foreground)
                                            .child(format!("+{collapsed_extra}")),
                                    )
                                })
                                .child(
                                    div()
                                        .id(format!("track-pin-{track_id}"))
                                        .size(px(15.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(theme.radius)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.accent))
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                cx.stop_propagation();
                                                this.toggle_pin_track(track_id, cx);
                                            },
                                        ))
                                        .child(Icon::new(IconName::ArrowUp).size_2p5().text_color(
                                            if pinned {
                                                theme.cyan
                                            } else {
                                                theme.muted_foreground.opacity(0.6)
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .id(format!("track-hide-{track_id}"))
                                        .size(px(15.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(theme.radius)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.accent))
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                cx.stop_propagation();
                                                this.hide_track(track_id, cx);
                                            },
                                        ))
                                        .child(
                                            Icon::new(IconName::X)
                                                .size_2p5()
                                                .text_color(theme.muted_foreground.opacity(0.6)),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px_1()
                                        .rounded(theme.radius)
                                        .bg(badge_bg)
                                        .font_family(theme.mono_font_family.clone())
                                        .text_size(px(10.))
                                        .text_color(accent_color)
                                        .child(if domain == TrackDomain::Other {
                                            "SYS"
                                        } else if is_gpu {
                                            "GPU"
                                        } else {
                                            "CPU"
                                        }),
                                )
                            })
                            .into_any_element()
                    }
                }
            }))
            .child(div().h(bottom_spacer_h).flex_shrink_0())
    }
}
