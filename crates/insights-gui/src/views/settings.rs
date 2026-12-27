//! A single scrollable property list. Only explicit navigation moves the view.
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable, Icon, Selectable, Sizable,
    button::{ButtonGroup, ButtonVariants},
    checkbox::Checkbox,
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
    theme::{ActiveTheme, Theme},
};
use gpui_kit::{
    App, Context, FocusHandle, Focusable, FontWeight, IntoElement, Render, ScrollHandle,
    SharedString, WeakEntity, Window, div, prelude::*, px,
};
use insights_i18n::{Language, t, tf};
use insights_tools::ToolKind;

mod tools;

use crate::theme::ColorScale;
use crate::{
    style::{self, ChromeStyle, DETAIL, GROUP_GAP, INSET, ROW, TEXT},
    theme::{ALLOWED_TARGET_FPS, TimeUnit, UserPreferences},
    workspace::Workspace,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SettingsSection {
    Preferences,
    ExternalTools,
    Tool(ToolKind),
}

pub(crate) struct SettingsPage {
    workspace: WeakEntity<Workspace>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    tools_focus: FocusHandle,
    suite_focus: Vec<FocusHandle>,
    expanded: Option<ToolKind>,
}

fn label_width(compact: bool) -> gpui_kit::Pixels {
    px(if compact { 150. } else { 180. })
}

fn settings_section(id: &'static str) -> gpui_kit::Stateful<gpui_kit::Div> {
    div().id(id).w_full().max_w(px(1040.)).flex_shrink_0()
}

fn section_heading(theme: &Theme, icon: IconName, label: &'static str) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .h(px(20.))
        .gap_1p5()
        .child(
            Icon::new(icon)
                .size_3p5()
                .text_color(ChromeStyle::new(theme).accent),
        )
        .child(style::panel_label(theme, label).text_size(px(13.)))
}

impl SettingsPage {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            tools_focus: cx.focus_handle(),
            suite_focus: insights_tools::downloads::packages()
                .map(|_| cx.focus_handle())
                .collect(),
            expanded: None,
        }
    }

    pub(crate) fn jump_to(&mut self, section: SettingsSection, window: &mut Window, cx: &mut App) {
        // The preferences, tools header and each suite are direct scroll children.
        let (index, focus) = match section {
            SettingsSection::Preferences => (0, &self.focus),
            SettingsSection::ExternalTools => (1, &self.tools_focus),
            SettingsSection::Tool(kind) => {
                if let Some((index, package)) = insights_tools::downloads::packages()
                    .enumerate()
                    .find(|(_, p)| p.components.contains(&kind))
                {
                    self.expanded = Some(package.kind);
                    (index + 2, &self.suite_focus[index])
                } else {
                    (1, &self.tools_focus)
                }
            }
        };
        self.scroll.scroll_to_top_of_item(index);
        focus.focus(window, cx);
    }

    #[cfg(test)]
    pub(crate) fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll
    }

    fn choices<T: Copy + Eq + 'static, const N: usize>(
        &self,
        colors: ChromeStyle,
        id: &'static str,
        options: [(T, impl Into<SharedString>); N],
        selected: T,
        hint: &'static str,
        change: fn(&mut UserPreferences, T),
    ) -> ButtonGroup {
        let workspace = self.workspace.clone();
        let values = options.each_ref().map(|(value, _)| *value);
        ButtonGroup::new(id)
            .compact()
            .p(px(1.))
            .rounded(px(6.))
            .bg(colors.hover)
            .children(options.into_iter().enumerate().map(|(i, (value, label))| {
                style::button((id, i))
                    .ghost()
                    .p_0()
                    .tooltip(hint)
                    .selected(value == selected)
                    .bg(gpui_kit::transparent_black())
                    .map(|button| {
                        let label = label.into();
                        button.accessibility_label(label.clone()).child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(style::CONTROL)
                                .px_2()
                                .min_w(px(44.))
                                .rounded(style::BUTTON_RADIUS)
                                .text_size(TEXT)
                                .text_color(colors.secondary)
                                .when(value == selected, |el| {
                                    el.bg(colors.segment)
                                        .text_color(colors.text)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .shadow_sm()
                                })
                                .when(value != selected, |el| {
                                    el.hover(|s| {
                                        s.text_color(colors.text).bg(colors.border.opacity(0.6))
                                    })
                                })
                                .child(label),
                        )
                    })
            }))
            .on_click(move |indices, window, cx| {
                if let Some(&value) = indices.first().and_then(|&i| values.get(i))
                    && value != selected
                {
                    let _ = workspace.update(cx, |ws, cx| {
                        ws.update_preferences(|prefs| change(prefs, value), window, cx);
                    });
                }
            })
    }

    fn color_scale(&self, selected: ColorScale) -> impl IntoElement + use<> {
        let workspace = self.workspace.clone();
        let preview = |scale: ColorScale| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(style::scale_preview(80, move |t| scale.sample(t).fill))
                .child(scale.label())
        };
        style::button("pref-color-scale")
            .w(px(182.))
            .justify_between()
            .dropdown_caret(true)
            .accessibility_label(format!(
                "{} · {}",
                t!("ui.settings.color_scale"),
                selected.label()
            ))
            .child(preview(selected))
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.min_w(px(182.));
                for scale in ColorScale::ALL {
                    let ws = workspace.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| preview(scale))
                            .accessibility_label(scale.label())
                            .checked(scale == selected)
                            .on_click(move |_, window, cx| {
                                let _ = ws.update(cx, |ws, cx| {
                                    ws.update_preferences(
                                        |prefs| prefs.color_scale = scale,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn toggle(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        change: fn(&mut UserPreferences, bool),
    ) -> Checkbox {
        let workspace = self.workspace.clone();
        Checkbox::new(id)
            .xsmall()
            .checked(checked)
            .accessibility_label(label)
            .label(if checked {
                t!("ui.settings.enabled")
            } else {
                t!("ui.settings.disabled")
            })
            .on_change(move |&value, window, cx| {
                let _ = workspace.update(cx, |ws, cx| {
                    ws.update_preferences(|prefs| change(prefs, value), window, cx)
                });
            })
    }

    fn preferences(
        &self,
        theme: &Theme,
        prefs: &UserPreferences,
        compact: bool,
    ) -> impl IntoElement {
        let colors = ChromeStyle::new(theme);
        let width = label_width(compact);
        let row = |label| style::property_row(theme, label, Some(width)).h(ROW);
        let section = |icon, label| {
            div()
                .flex()
                .flex_col()
                .child(section_heading(theme, icon, label))
        };
        let theme_choice = self.choices(
            colors,
            "pref-theme",
            [
                (false, t!("ui.settings.dark")),
                (true, t!("ui.settings.light")),
            ],
            !theme.is_dark(),
            t!("ui.settings.apply_this_theme_immediately_and_on"),
            UserPreferences::set_light,
        );
        let language = self.choices(
            colors,
            "pref-language",
            [
                (Language::System, t!("ui.settings.system")),
                (Language::English, "English"),
                (Language::SimplifiedChinese, "简体中文"),
            ],
            prefs.language,
            t!("ui.settings.change_the_interface_language"),
            |prefs, language| prefs.language = language,
        );
        let fps = self.choices(
            colors,
            "pref-fps",
            ALLOWED_TARGET_FPS.map(|fps| (fps, fps.to_string())),
            prefs.target_fps,
            t!("ui.settings.sets_the_frame_budget_for_the"),
            |prefs, fps| prefs.target_fps = fps,
        );
        let unit = self.choices(
            colors,
            "pref-unit",
            [TimeUnit::Auto, TimeUnit::Ms, TimeUnit::Us].map(|unit| (unit, unit.label())),
            prefs.time_unit,
            t!("ui.settings.display_durations_in_the_timeline"),
            |prefs, unit| prefs.time_unit = unit,
        );
        let wheel = self.choices(
            colors,
            "pref-wheel",
            [
                (true, t!("ui.settings.zoom")),
                (false, t!("ui.settings.scroll_tracks")),
            ],
            prefs.wheel_zoom,
            t!("ui.settings.ctrl_scroll_always_zooms_at_the"),
            |prefs, zoom| prefs.wheel_zoom = zoom,
        );
        let inspector = self.toggle(
            "pref-default-inspector",
            t!("ui.settings.show_inspector_on_launch"),
            prefs.default_inspector_open,
            |prefs, open| prefs.default_inspector_open = open,
        );
        let analysis = self.toggle(
            "pref-default-bottom",
            t!("ui.settings.show_analysis_panels_on_launch"),
            prefs.default_bottom_open,
            |prefs, open| prefs.default_bottom_open = open,
        );

        settings_section("settings-preferences")
            .mb(GROUP_GAP)
            .flex()
            .flex_col()
            .gap(if compact { px(6.) } else { GROUP_GAP })
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("ui.common.settings")),
            )
            .child(
                section(IconName::Palette, t!("ui.settings.appearance"))
                    .child(row(t!("ui.settings.theme")).child(theme_choice))
                    .child(
                        row(t!("ui.settings.color_scale"))
                            .child(self.color_scale(prefs.color_scale)),
                    )
                    .child(row(t!("ui.settings.language")).child(language)),
            )
            .child(
                section(IconName::Activity, t!("ui.common.timeline"))
                    .child(
                        row(t!("ui.settings.target_fps")).child(fps).child(
                            div()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(format!("{:.2} ms", prefs.frame_budget_ns() as f64 / 1e6)),
                        ),
                    )
                    .child(row(t!("ui.settings.time_unit")).child(unit))
                    .child(row(t!("ui.settings.mouse_wheel")).child(wheel)),
            )
            .child(
                section(IconName::PanelsTopLeft, t!("ui.settings.workbench"))
                    .child(row(t!("ui.settings.inspector_on_launch")).child(inspector))
                    .child(row(t!("ui.settings.analysis_on_launch")).child(analysis)),
            )
    }

    fn storage(&self, theme: &Theme, ws: &Workspace, compact: bool) -> impl IntoElement {
        let clear_ws = self.workspace.clone();
        let cache = &ws.cache_stats;
        let cache_mb = format!("{:.2}", cache.bytes as f64 / (1024.0 * 1024.0));
        let row = || {
            div()
                .h(ROW)
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(theme.table_row_border)
        };
        let label = || div().w(label_width(compact)).flex_shrink_0();
        settings_section("settings-storage")
            .mt(GROUP_GAP)
            .child(
                div()
                    .h(ROW)
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(section_heading(
                        theme,
                        IconName::Layers,
                        t!("ui.settings.cache"),
                    )),
            )
            .child(
                row()
                    .child(
                        label()
                            .whitespace_nowrap()
                            .child(t!("ui.settings.decode_cache")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(DETAIL)
                            .text_color(theme.muted_foreground)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(tf!(
                                "ui.settings.decode_cache_summary",
                                files = cache.files,
                                mb = cache_mb
                            )),
                    )
                    .child(
                        style::button("settings-clear-cache")
                            .secondary()
                            .disabled(cache.files == 0)
                            .label(t!("ui.settings.clear_cache"))
                            .on_click(move |_, _, cx| {
                                let _ = clear_ws.update(cx, |ws, cx| ws.clear_decode_cache(cx));
                            }),
                    ),
            )
    }
}

impl Focusable for SettingsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let ws = workspace.read(cx);
        let theme = &ChromeStyle::panel_theme(cx.theme());
        let compact = window.viewport_size().width < px(900.);
        div()
            .size_full()
            .py(INSET)
            .bg(theme.background)
            .text_size(TEXT)
            .text_color(theme.foreground)
            .child(
                // Keep the overlay outside the scrolling content so its thumb stays in view.
                div()
                    .relative()
                    .size_full()
                    .child(
                        div()
                            .id("settings-detail-scroll")
                            .track_focus(&self.focus)
                            .size_full()
                            .px(px(if compact { 20. } else { 32. }))
                            .flex()
                            .flex_col()
                            .items_center()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(self.preferences(theme, &ws.prefs, compact))
                            .child(self.tools_header(theme, ws, compact))
                            .children(
                                ws.downloads
                                    .iter()
                                    .enumerate()
                                    .map(|(index, row)| self.tool_row(theme, ws, index, row, cx)),
                            )
                            .child(self.storage(theme, ws, compact)),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .into_any_element()
    }
}
