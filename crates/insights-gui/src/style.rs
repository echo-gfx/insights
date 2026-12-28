//! Shared metrics and primitives for the workbench chrome and property lists.
//! Data marks, ruler ticks and hit targets in the timeline have their own scale.
use gpui_kit::assets::IconName;
use gpui_kit::base::{Transition, TransitionId, transition};
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable,
    button::{Button, ButtonVariants},
    theme::Theme,
    tooltip::Tooltip,
};
use gpui_kit::{
    AnimationExt, AnyElement, App, Div, ElementId, FontWeight, Hsla, Pixels, RenderOnce,
    SharedString, Window, div, prelude::*, px, radians,
};

pub(crate) const TEXT: Pixels = px(12.);
pub(crate) const DETAIL: Pixels = px(11.);
pub(crate) const CONTROL: Pixels = px(24.);
pub(crate) const SEARCH: Pixels = px(28.);
pub(crate) const TITLE_HEIGHT: Pixels = px(36.);
pub(crate) const TITLE_BUTTON: Pixels = px(26.);
pub(crate) const RAIL_WIDTH: Pixels = px(44.);
pub(crate) const SIDEBAR_WIDTH: Pixels = px(160.);
/// Horizontal inset for the rail icon and title.
pub(crate) const RAIL_ITEM_MARGIN: Pixels = px(5.);
pub(crate) const BUTTON_RADIUS: Pixels = px(5.);
pub(crate) const SURFACE_RADIUS: Pixels = px(8.);
pub(crate) const ROW: Pixels = px(28.);
pub(crate) const GROUP_GAP: Pixels = px(12.);
pub(crate) const INSET: Pixels = px(12.);

/// Sample the current state when a control changes direction mid-transition.
pub(crate) fn control_progress(
    id: impl Into<TransitionId>,
    active: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let motion = &cx.theme().motion;
    transition(
        id,
        if active { 1_f32 } else { 0. },
        Transition::new(motion.duration_fast).easing(motion.easing_move.clone()),
        window,
        cx,
    )
}

#[derive(IntoElement)]
pub(crate) struct DisclosureIcon {
    id: TransitionId,
    expanded: bool,
}

impl DisclosureIcon {
    pub(crate) fn new(id: impl Into<TransitionId>, expanded: bool) -> Self {
        Self {
            id: id.into(),
            expanded,
        }
    }
}

impl RenderOnce for DisclosureIcon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let progress = control_progress(self.id, self.expanded, window, cx);
        disclosure_icon(progress, cx.theme().muted_foreground)
    }
}

pub(crate) fn disclosure_icon(progress: f32, color: Hsla) -> Icon {
    Icon::new(IconName::ChevronRight)
        .size_3()
        .rotate(radians(std::f32::consts::FRAC_PI_2 * progress))
        .text_color(color)
}

pub(crate) fn enter_animation(theme: &Theme) -> gpui_kit::Animation {
    let easing = theme.motion.easing_enter.clone();
    gpui_kit::Animation::new(theme.motion.duration_fast).with_easing(move |t| easing.sample(t))
}

pub(crate) fn popup<E: IntoElement + Styled + 'static>(
    id: impl Into<ElementId>,
    surface: E,
    from: Pixels,
    theme: &Theme,
) -> gpui_kit::AnimationElement<E> {
    surface.with_animation(id, enter_animation(theme), move |el, t| {
        el.relative().top(from * (1. - t)).opacity(t)
    })
}

pub(crate) fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .xsmall()
        .h(CONTROL)
        .px_2()
        .rounded(BUTTON_RADIUS)
}

pub(crate) fn icon_button(id: &'static str, icon: IconName, label: &'static str) -> Button {
    button(id)
        .ghost()
        .size(TITLE_BUTTON)
        .p_0()
        .accessibility_label(label)
        .tooltip(label)
        .child(Icon::new(icon).size_4())
}

pub(crate) fn floating<S: Styled>(surface: S, theme: &Theme) -> S {
    surface
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius_lg)
        .shadow_sm()
}

pub(crate) fn tooltip(text: impl Into<SharedString>, theme: &Theme) -> Tooltip {
    floating(Tooltip::new(text.into()), theme)
        .text_size(TEXT)
        .px_2()
        .py_1()
        .gap_2()
}

pub(crate) fn panel_label(theme: &Theme, label: impl Into<SharedString>) -> Div {
    div()
        .text_size(TEXT)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.foreground)
        .child(label.into())
}

pub(crate) fn section(theme: &Theme, label: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(panel_label(theme, label))
}

/// A low-contrast rectangular label that also conveys its status in text.
pub(crate) fn badge(theme: &Theme, label: impl Into<SharedString>, ink: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .h(px(18.))
        .px_1p5()
        .rounded(theme.radius)
        .bg(ink.opacity(0.10))
        .text_size(DETAIL)
        .text_color(ink)
        .whitespace_nowrap()
        .child(label.into())
}

pub(crate) fn rule(theme: &Theme) -> Div {
    div()
        .h(px(1.))
        .w_full()
        .flex_shrink_0()
        .bg(theme.table_row_border)
}

pub(crate) fn property_row(
    theme: &Theme,
    label: impl Into<SharedString>,
    width: Option<Pixels>,
) -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .h(CONTROL)
        .flex()
        .items_center()
        .gap_2()
        .text_size(TEXT)
        .child(
            div()
                .flex_shrink_0()
                .when_some(width, |el, width| el.w(width))
                .text_color(theme.muted_foreground)
                .whitespace_nowrap()
                .child(label.into()),
        )
}

pub(crate) fn value_cell(theme: &Theme, value: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.foreground)
        .text_right()
        .text_ellipsis()
        .overflow_hidden()
        .whitespace_nowrap()
        .child(value.into())
}

pub(crate) fn kv_row(
    theme: &Theme,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    value_color: Option<Hsla>,
    is_last: bool,
) -> Div {
    property_row(theme, label, None)
        .when(!is_last, |this| {
            this.border_b_1().border_color(theme.table_row_border)
        })
        .child(value_cell(theme, value).when_some(value_color, |el, ink| el.text_color(ink)))
}

pub(crate) fn kv_group(theme: &Theme, rows: Vec<AnyElement>) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(BUTTON_RADIUS)
        .bg(theme.foreground.opacity(0.032))
        .px_1p5()
        .children(rows)
}
