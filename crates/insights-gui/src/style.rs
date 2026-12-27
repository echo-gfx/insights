//! Shared metrics and primitives for the workbench chrome and property lists.
//! Data marks, ruler ticks and hit targets in the timeline have their own scale.
use gpui_kit::component::{Sizable, button::Button, theme::Theme, tooltip::Tooltip};
use gpui_kit::{
    AnimationExt, AnyElement, Div, ElementId, FontWeight, Hsla, Pixels, SharedString, div,
    prelude::*, px, rgb,
};

pub(crate) const TEXT: Pixels = px(12.);
pub(crate) const DETAIL: Pixels = px(11.);
pub(crate) const CONTROL: Pixels = px(24.);
pub(crate) const SEARCH: Pixels = px(28.);
pub(crate) const TITLE_HEIGHT: Pixels = px(36.);
pub(crate) const TITLE_BUTTON: Pixels = px(26.);
pub(crate) const RAIL_WIDTH: Pixels = px(44.);
pub(crate) const SIDEBAR_WIDTH: Pixels = px(144.);
/// Horizontal margin between a rail item's edge and its highlight row.
pub(crate) const RAIL_ITEM_MARGIN: Pixels = px(6.);
pub(crate) const BUTTON_RADIUS: Pixels = px(5.);
pub(crate) const SURFACE_RADIUS: Pixels = px(8.);
pub(crate) const ROW: Pixels = px(28.);
pub(crate) const GROUP_GAP: Pixels = px(12.);
pub(crate) const INSET: Pixels = px(12.);

/// Application surfaces have a softer palette than the trace canvas. Keep it
/// local so changing a control never changes the meaning of a timeline color.
#[derive(Clone, Copy)]
pub(crate) struct ChromeStyle {
    pub page: Hsla,
    pub bar: Hsla,
    pub panel: Hsla,
    pub raised: Hsla,
    pub text: Hsla,
    pub secondary: Hsla,
    pub accent: Hsla,
    pub border: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub field: Hsla,
    pub segment: Hsla,
}

impl ChromeStyle {
    pub fn new(theme: &Theme) -> Self {
        Self::palette(theme.is_dark())
    }

    pub(crate) fn palette(dark: bool) -> Self {
        let color = |night, day| rgb(if dark { night } else { day }).into();
        Self {
            page: color(0x15171b, 0xf5f6f8),
            bar: color(0x1c1f24, 0xf0f2f5),
            panel: color(0x191c20, 0xffffff),
            raised: color(0x272b31, 0xffffff),
            text: color(0xe6e8eb, 0x25282d),
            secondary: color(0xa4aab4, 0x606873),
            accent: color(0x7ed6c9, 0x08766c),
            border: color(0x31353c, 0xdcdfe4),
            hover: color(0x292e35, 0xe8ebef),
            selected: color(0x253e3e, 0xd9eeea),
            field: color(0x272b31, 0xffffff),
            segment: color(0x393f48, 0xffffff),
        }
    }

    /// Adapt existing inspector and table renderers without installing a
    /// second global GPUI theme or changing the timeline's drawing palette.
    pub fn panel_theme(base: &Theme) -> Theme {
        let c = Self::new(base);
        let mut theme = base.clone();
        theme.background = c.page;
        theme.sidebar = c.panel;
        theme.popover = c.raised;
        theme.foreground = c.text;
        theme.muted_foreground = c.secondary;
        theme.accent = c.hover;
        theme.sidebar_accent = c.selected;
        theme.border = c.border;
        theme.table_row_border = c.border.opacity(0.55);
        theme.radius = px(4.);
        theme.radius_lg = SURFACE_RADIUS;
        if !theme.is_dark() {
            theme.success = rgb(0x0b7352).into();
        }
        theme
    }
}

pub(crate) fn enter_animation(theme: &Theme) -> gpui_kit::Animation {
    let easing = theme.motion.easing_enter.clone();
    gpui_kit::Animation::new(theme.motion.duration_normal).with_easing(move |t| easing.sample(t))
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

pub(crate) fn scale_preview(width: usize, color_at: impl Fn(f32) -> Hsla + 'static) -> Div {
    use gpui_kit::{bounds, canvas, fill, point, size};

    div()
        .w(px(width as f32))
        .h(px(8.))
        .flex_shrink_0()
        .rounded(px(2.))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |area, _, window, _| {
                    for x in 0..width {
                        let color = color_at(x as f32 / (width - 1) as f32);
                        let origin = point(area.origin.x + px(x as f32), area.origin.y);
                        window.paint_quad(fill(
                            bounds(origin, size(px(1.), area.size.height)),
                            color,
                        ));
                    }
                },
            )
            .size_full(),
        )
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
