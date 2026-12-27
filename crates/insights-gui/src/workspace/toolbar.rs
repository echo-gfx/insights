//! Three independent regions. Only the middle one fixes a width. Session
//! names and window controls must never push search out of its center slot.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon, Sizable, TitleBar, WindowExt,
    button::{Button, ButtonVariants},
    input::Input,
    theme::ActiveTheme,
};
use gpui_kit::{
    Context, Focusable, IntoElement, Pixels, TestSupportExt, Window, div, prelude::*, px,
};
use insights_i18n::t;

use super::{AppPage, Workspace};
use crate::style::{self, ChromeStyle, RAIL_WIDTH, SEARCH, TITLE_BUTTON};

#[derive(Debug, Clone, Copy)]
pub(super) struct ToolbarLayout {
    pub search: Pixels,
    pub filename: Pixels,
    pub compact: bool,
}

impl ToolbarLayout {
    fn new(available: Pixels) -> Self {
        let width = f32::from(available);
        let (search, filename) = if width >= 1440. {
            (360., 420.)
        } else if width >= 1120. {
            (320., 320.)
        } else if width >= 880. {
            (272., 220.)
        } else {
            (224., 140.)
        };
        // Allow for the rail toggle, file icon, chevron and a draggable gap.
        let space = (available - px(search)) / 2. - RAIL_WIDTH - px(64.);
        Self {
            search: px(search),
            filename: px(filename).min(space.max(px(32.))),
            compact: width < 880.,
        }
    }
}

fn icon_button(id: &'static str, icon: IconName, label: &'static str) -> Button {
    style::button(id)
        .ghost()
        .size(TITLE_BUTTON)
        .p_0()
        .accessibility_label(label)
        .tooltip(label)
        .child(Icon::new(icon).size_4())
}

fn panel_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    active: bool,
    colors: ChromeStyle,
) -> Button {
    icon_button(id, icon, label)
        .toggled(active)
        .text_color(colors.secondary)
        .when(active, |this| {
            this.bg(colors.selected).text_color(colors.accent)
        })
}

fn shortcut(label: &'static str, colors: ChromeStyle) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(style::DETAIL)
        .text_color(colors.secondary)
        .child(label)
}

/// Stops pointer-press propagation in the bubble phase so Win32 `WM_NCLBUTTONDOWN`
/// inside `TitleBar`'s `WindowControlArea::Drag` region never falls through to
/// `DefWindowProcW`'s native caption move loop and swallows `MouseUp` on toolbar
/// controls, while keeping empty toolbar space draggable and letting child
/// `Button`/`Input`/`Popover` press handlers run first.
fn toolbar_control(child: impl IntoElement) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(child)
}

impl Workspace {
    pub(super) fn render_toolbar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = ChromeStyle::new(cx.theme());
        let inset = self.title_inset;
        let layout = ToolbarLayout::new(window.viewport_size().width - inset);
        let analysis = self.analysis_visible();
        let (bottom, inspector) = self.panel_visibility(cx);
        let workspace = cx.weak_entity();
        let side = || div().flex_1().min_w_0().flex().items_center();
        let left = side()
            .child(
                div()
                    .w(RAIL_WIDTH)
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(toolbar_control(
                        panel_button(
                            "toggle-sidebar",
                            IconName::PanelLeft,
                            t!("ui.toolbar.toggle_sidebar_ctrl_b"),
                            self.sidebar_expanded,
                            colors,
                        )
                        .on_click(cx.listener(|ws, _, _, cx| ws.toggle_sidebar(cx))),
                    )),
            )
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(self.session_menu(layout, cx)),
            );
        let right = side().justify_end().when(analysis, |this| {
            this.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(self.coloring_menu(layout.compact, cx))
                    .child(
                        panel_button(
                            "toggle-bottom-drawer",
                            IconName::PanelBottom,
                            t!("ui.toolbar.toggle_analysis_panels_ctrl_j"),
                            bottom,
                            colors,
                        )
                        .on_click(
                            cx.listener(|ws, _, window, cx| ws.toggle_bottom_drawer(window, cx)),
                        ),
                    )
                    .child(
                        panel_button(
                            "toggle-inspector",
                            IconName::PanelRight,
                            t!("ui.toolbar.toggle_inspector_ctrl_i"),
                            inspector || window.has_active_sheet(cx),
                            colors,
                        )
                        .mr_2()
                        .on_click(cx.listener(|ws, _, window, cx| ws.toggle_inspector(window, cx))),
                    ),
            )
        });

        TitleBar::new()
            .h(style::TITLE_HEIGHT)
            .bg(colors.bar)
            .border_color(colors.border)
            // Keep the platform's traffic light inset on macOS. Elsewhere the
            // rail supplies its own padding and TitleBar places native buttons.
            .when(!cfg!(target_os = "macos"), |bar| bar.pl_0())
            .child(
                div()
                    .size_full()
                    .on_children_prepainted(move |bounds, window, _| {
                        // Use the space TitleBar actually granted us, including
                        // desktop-specific button layouts and fullscreen insets.
                        let Some(content) = bounds.first() else {
                            return;
                        };
                        let measured =
                            (window.viewport_size().width - content.size.width).max(px(0.));
                        if (measured - inset).abs() >= px(1.) {
                            let workspace = workspace.clone();
                            window.on_next_frame(move |_, cx| {
                                let _ = workspace.update(cx, |ws, cx| {
                                    ws.title_inset = measured;
                                    cx.notify();
                                });
                            });
                        }
                    })
                    .child(
                        div()
                            .id("toolbar-content")
                            .test_support()
                            .size_full()
                            .flex()
                            .items_center()
                            .text_color(colors.text)
                            .child(left)
                            .child(self.search_center(layout, window, cx))
                            .child(right),
                    ),
            )
    }

    fn coloring_menu(&self, compact: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        use crate::theme::TimelineColoring;
        use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};

        let ws = cx.weak_entity();
        let mode = self.prefs.timeline_coloring;
        let scale = self.prefs.color_scale;
        let label = t!("ui.timeline.coloring");
        let button = style::button("timeline-coloring")
            .ghost()
            .h(TITLE_BUTTON)
            .px_1p5()
            .dropdown_caret(true);
        let icon = Icon::new(IconName::Palette).size_4();
        let (button, hint) = if mode == TimelineColoring::Duration {
            let budget_ns = self.prefs.frame_budget_ns();
            let limit_ns = budget_ns as f64 * 2.;
            let limit = crate::session::format_duration(limit_ns, self.prefs.time_unit);
            let hint = format!(
                "{label} · {} · {} · 0 – {limit}",
                t!("ui.timeline.by_duration"),
                scale.label()
            );
            let button = if compact {
                button.child(icon)
            } else {
                button.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(style::DETAIL)
                        .child("0")
                        .child(style::scale_preview(48, move |t| {
                            scale.duration(t as f64 * limit_ns, budget_ns).fill
                        }))
                        .child(limit),
                )
            };
            (button, hint)
        } else {
            (
                button.child(icon),
                format!("{label} · {}", t!("ui.timeline.by_name")),
            )
        };
        button
            .accessibility_label(hint.clone())
            .tooltip(hint)
            .dropdown_menu(move |mut menu, _, _| {
                for (value, title) in [
                    (TimelineColoring::Name, t!("ui.timeline.by_name")),
                    (TimelineColoring::Duration, t!("ui.timeline.by_duration")),
                ] {
                    let ws = ws.clone();
                    menu = menu.item(PopupMenuItem::new(title).checked(value == mode).on_click(
                        move |_, window, cx| {
                            let _ = ws.update(cx, |ws, cx| {
                                ws.update_preferences(
                                    |prefs| prefs.timeline_coloring = value,
                                    window,
                                    cx,
                                );
                            });
                        },
                    ));
                }
                menu
            })
    }

    fn search_center(
        &self,
        layout: ToolbarLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = ChromeStyle::new(cx.theme());
        let open = cx.listener(|ws, _, window, cx| ws.open_commands(window, cx));
        let search_icon = || {
            Icon::new(IconName::Search)
                .size_3p5()
                .text_color(colors.secondary)
        };

        if !self.analysis_visible() {
            return toolbar_control(
                Button::new("commands")
                    .ghost()
                    .small()
                    .flex_shrink_0()
                    .w(layout.search)
                    .h(SEARCH)
                    .p_0()
                    .rounded(px(7.))
                    .bg(colors.field)
                    .border_1()
                    .border_color(colors.border)
                    .accessibility_label(t!("ui.toolbar.search_commands"))
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .px_2()
                            .items_center()
                            .gap_2()
                            .child(search_icon())
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(style::TEXT)
                                    .text_color(colors.secondary)
                                    .child(t!("ui.common.search_commands")),
                            )
                            .child(shortcut("Ctrl Shift P", colors)),
                    )
                    .on_click(open),
            )
            .into_any_element();
        }

        let has_query = !self.search_query.is_empty();
        let focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let input = Styled::h(
            Input::new(&self.search_input)
                .id("slice-search-input")
                .aria_label(t!("ui.toolbar.search_slices"))
                .appearance(false)
                .bordered(false)
                .xsmall()
                .when(!layout.compact || !has_query, |input| {
                    input.prefix(search_icon())
                })
                .when(!has_query && !focused, |input| {
                    // Keep the shortcut inside the input's focus target.
                    input.suffix(
                        div()
                            .id("search-shortcut")
                            .test_support()
                            .child(shortcut("Ctrl F", colors)),
                    )
                }),
            TITLE_BUTTON,
        );
        div()
            .id("search-center")
            .test_support()
            .flex_shrink_0()
            .w(layout.search)
            .h(SEARCH)
            .rounded(px(7.))
            .bg(colors.field)
            .border_1()
            .border_color(if focused {
                colors.accent
            } else {
                colors.border
            })
            .flex()
            .items_center()
            .pl_2()
            .pr_0p5()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(div().min_w_0().flex_1().child(input))
            .when(has_query, |bar| {
                let count = self.search_count();
                let (label, hint) = self.search_labels(count, layout.compact);
                let nav = |id, icon, tip| {
                    icon_button(id, icon, tip).size(px(if layout.compact { 20. } else { 22. }))
                };
                bar.child(
                    div()
                        .id("search-match-count")
                        .flex_shrink_0()
                        .max_w(px(if layout.compact { 68. } else { 102. }))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .text_size(style::DETAIL)
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(if count == 0 && self.search_task.is_none() {
                            cx.theme().warning
                        } else {
                            colors.secondary
                        })
                        .child(label)
                        .tooltip(move |window, cx| {
                            style::tooltip(hint.clone(), cx.theme()).build(window, cx)
                        }),
                )
                .child(
                    nav(
                        "search-prev",
                        IconName::ChevronUp,
                        t!("ui.toolbar.previous_match_shift_enter_shift_f3"),
                    )
                    .on_click(cx.listener(|ws, _, _, cx| ws.step_search(-1, cx))),
                )
                .child(
                    nav(
                        "search-next",
                        IconName::ChevronDown,
                        t!("ui.toolbar.next_match_enter_f3"),
                    )
                    .on_click(cx.listener(|ws, _, _, cx| ws.step_search(1, cx))),
                )
                .child(
                    nav(
                        "search-clear",
                        IconName::X,
                        t!("ui.toolbar.clear_search_esc"),
                    )
                    .on_click(cx.listener(|ws, _, window, cx| ws.clear_search(window, cx))),
                )
            })
            .child(
                div()
                    .w(px(1.))
                    .h(px(14.))
                    .mx_1()
                    .bg(colors.secondary.opacity(0.3)),
            )
            .child(
                icon_button(
                    "commands",
                    IconName::SquareChevronRight,
                    t!("ui.toolbar.search_commands_ctrl_shift_p"),
                )
                .size(px(22.))
                .text_color(colors.secondary)
                .on_click(open),
            )
            .into_any_element()
    }

    /// Keep the current side and position legible even when counting millions
    /// of slices. The tooltip always gives the exact position and total.
    fn search_labels(&self, count: usize, compact: bool) -> (String, String) {
        if self.search_task.is_some() {
            return (
                t!("ui.toolbar.searching").into(),
                t!("ui.toolbar.searching").into(),
            );
        }
        let position = self.search_cursor.map_or(0, |i| i + 1);
        let (side, initial) = match self.search_cursor {
            Some(i) if self.page == AppPage::Compare => {
                if i < self.search_matches[0].len() {
                    (t!("ui.toolbar.base"), "B ")
                } else {
                    (t!("ui.toolbar.head"), "H ")
                }
            }
            _ => ("", ""),
        };
        let full = format!("{side}{position}/{count}");
        let limit = if compact { 10 } else { 15 };
        let label = if full.len() <= limit {
            full.clone()
        } else {
            let short = format!("{initial}{position}/{count}");
            if short.len() <= limit {
                short
            } else if position == 0 {
                count.to_string()
            } else {
                format!("{initial}#{position}")
            }
        };
        (label, full)
    }
}
