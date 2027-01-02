//! Three independent regions. Only the middle one fixes a width. Session
//! names and window controls must never push search out of its center slot.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable, Icon, Sizable, TitleBar, WindowExt,
    button::{Button, ButtonVariants},
    input::Input,
    kbd::Kbd,
    theme::{ActiveTheme, Theme},
};
use gpui_kit::{
    Context, Focusable, IntoElement, Pixels, TestSupportExt, Window, div, prelude::*, px,
};
use insights_i18n::{t, tf};

use super::{AppPage, TimelineTarget, Workspace};
use crate::actions::{FocusSearch, ShowCommands, WORKSPACE_CONTEXT};
use crate::style::{self, RAIL_WIDTH, SEARCH, TITLE_BUTTON, icon_button};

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

fn panel_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    active: bool,
    theme: &Theme,
) -> Button {
    icon_button(id, icon, label)
        .toggled(active)
        .text_color(theme.muted_foreground)
        .when(active, |this| {
            this.bg(theme.popover).text_color(theme.foreground)
        })
}

pub(super) fn shortcut(
    action: &dyn gpui_kit::Action,
    window: &Window,
    theme: &Theme,
) -> impl IntoElement + use<> {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(style::DETAIL)
        .text_color(theme.muted_foreground)
        .children(
            Kbd::binding_for_action(action, Some(WORKSPACE_CONTEXT), window)
                .map(|key| key.appearance(false)),
        )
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
        let inset = self.title_inset;
        let layout = ToolbarLayout::new(window.viewport_size().width - inset);
        let analysis = self.analysis_visible();
        let (bottom, inspector) = self.panel_visibility(cx);
        let inspector_open = inspector || (analysis && window.has_active_sheet(cx));
        let theme = cx.theme();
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
                            theme,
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
                    .when(
                        self.page == AppPage::Workspace && !self.has_sources(),
                        |row| {
                            row.child(
                                icon_button("add-source", IconName::Plus, t!("ui.sources.add_tip"))
                                    .on_click(cx.listener(|ws, _, _, cx| ws.open_sources(cx))),
                            )
                        },
                    )
                    .child(
                        panel_button(
                            "toggle-bottom-drawer",
                            IconName::PanelBottom,
                            t!("ui.toolbar.toggle_analysis_panels_ctrl_j"),
                            bottom,
                            theme,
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
                            inspector_open,
                            theme,
                        )
                        .mr_2()
                        .on_click(cx.listener(|ws, _, window, cx| ws.toggle_inspector(window, cx))),
                    )
                    .when(self.live_active(), |row| {
                        row.child(
                            Button::new("live-stop")
                                .ghost()
                                .small()
                                .label(t!("ui.toolbar.stop_live"))
                                .on_click(cx.listener(|ws, _, _, cx| ws.stop_live(cx))),
                        )
                    })
                    .when(self.live_can_save(), |row| {
                        row.child(
                            Button::new("live-save")
                                .secondary()
                                .small()
                                .label(t!("ui.live.save"))
                                .on_click(cx.listener(|ws, _, _, cx| ws.save_live_capture(cx))),
                        )
                    }),
            )
        });

        TitleBar::new()
            .h(style::TITLE_HEIGHT)
            .bg(theme.title_bar)
            .border_color(theme.title_bar_border)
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
                            .text_color(theme.foreground)
                            .child(left)
                            .child(self.search_center(layout, window, cx))
                            .child(right),
                    ),
            )
    }

    fn search_center(
        &self,
        layout: ToolbarLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let open = cx.listener(|ws, _, window, cx| ws.open_commands(window, cx));
        let search_icon = || {
            Icon::new(IconName::Search)
                .size_3p5()
                .text_color(theme.muted_foreground)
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
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.input)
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
                                    .text_color(theme.muted_foreground)
                                    .child(t!("ui.common.search_commands")),
                            )
                            .child(shortcut(&ShowCommands, window, theme)),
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
        let filter = self
            .search_filter()
            .filter(|enabled| *enabled || focused || has_query);
        let input = Styled::h(
            Input::new(&self.search_input)
                .id("slice-search-input")
                .aria_label(t!("ui.toolbar.search_slices"))
                .appearance(false)
                .bordered(false)
                .xsmall()
                .when(
                    filter.is_none() && (!layout.compact || !has_query),
                    |input| input.prefix(search_icon()),
                )
                .when(!has_query && !focused, |input| {
                    // Keep the shortcut inside the input's focus target.
                    input.suffix(div().id("search-shortcut").test_support().child(shortcut(
                        &FocusSearch,
                        window,
                        theme,
                    )))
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
            .bg(theme.popover)
            .border_1()
            .border_color(if focused { theme.ring } else { theme.input })
            .flex()
            .items_center()
            .pl_2()
            .pr_0p5()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .when_some(filter, |bar, enabled| {
                bar.child(
                    panel_button(
                        "search-in-selection",
                        IconName::Funnel,
                        t!("ui.toolbar.search_in_selection"),
                        enabled,
                        theme,
                    )
                    .size(px(20.))
                    .on_click(cx.listener(|ws, _, window, cx| ws.toggle_search_filter(window, cx))),
                )
            })
            .child(div().min_w_0().flex_1().child(input))
            .when(has_query, |bar| {
                let count = self.search_count();
                let empty = count == 0 && !self.search_pending();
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
                        .text_color(if empty {
                            cx.theme().warning
                        } else {
                            theme.muted_foreground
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
                    .disabled(empty)
                    .on_click(cx.listener(|ws, _, _, cx| ws.step_search(-1, cx))),
                )
                .child(
                    nav(
                        "search-next",
                        IconName::ChevronDown,
                        t!("ui.toolbar.next_match_enter_f3"),
                    )
                    .disabled(empty)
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
                    .bg(theme.muted_foreground.opacity(0.3)),
            )
            .child(
                icon_button(
                    "commands",
                    IconName::SquareChevronRight,
                    t!("ui.toolbar.search_commands_ctrl_shift_p"),
                )
                .size(px(22.))
                .text_color(theme.muted_foreground)
                .on_click(open),
            )
            .into_any_element()
    }

    /// Keep the current side and position legible even when counting millions
    /// of slices. The tooltip always gives the exact position and total.
    pub(super) fn search_labels(&self, count: usize, compact: bool) -> (String, String) {
        if self.search_pending() {
            return (
                t!("ui.toolbar.searching").into(),
                t!("ui.toolbar.searching").into(),
            );
        }
        if count == 0 {
            let label = t!("ui.toolbar.no_matches");
            return (label.into(), label.into());
        }
        let Some(cursor) = self.search_cursor else {
            let hint = tf!("ui.toolbar.jump_to_match", count = count);
            let label = if count >= 1_000 || (compact && count >= 100) {
                crate::session::format_count(count as u64)
            } else if count == 1 {
                t!("ui.toolbar.one_match").into()
            } else {
                tf!("ui.toolbar.matches", count = count)
            };
            return (label, hint);
        };
        let position = cursor + 1;
        let (side, initial) = if self.page != AppPage::Compare {
            ("", "")
        } else if matches!(
            self.search_hit(cursor),
            Some((TimelineTarget::Compare(0), _))
        ) {
            (t!("ui.toolbar.base"), "B ")
        } else {
            (t!("ui.toolbar.head"), "H ")
        };
        let full = format!("{side}{position}/{count}");
        let limit = if compact { 10 } else { 15 };
        let label = if full.len() <= limit {
            full.clone()
        } else {
            let short = format!("{initial}{position}/{count}");
            if short.len() <= limit {
                short
            } else {
                format!("{initial}#{position}")
            }
        };
        (label, full)
    }
}
