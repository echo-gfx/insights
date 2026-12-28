//! Settings tabs share a fixed header and keep independent scroll positions.
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable, Icon, Selectable, Sizable,
    button::{ButtonGroup, ButtonVariants},
    checkbox::Checkbox,
    scroll::ScrollableElement,
    theme::{ActiveTheme, Theme},
};
use gpui_kit::{
    App, Context, FocusHandle, Focusable, FontWeight, IntoElement, KeyDownEvent, Render, Role,
    ScrollHandle, SharedString, WeakEntity, Window, div, prelude::*, px,
};
use insights_i18n::{Language, t};
use insights_tools::ToolKind;

mod tools;

use crate::{
    session::format_file_size,
    style::{self, TEXT},
    theme::{ALLOWED_TARGET_FPS, ThemePreference, TimeUnit, UserPreferences},
    workspace::Workspace,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SettingsSection {
    Preferences,
    ExternalTools,
    Tool(ToolKind),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Tools,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::General => t!("ui.settings.general"),
            Self::Tools => t!("ui.settings.external_tools"),
        }
    }
}

pub(crate) struct SettingsPage {
    workspace: WeakEntity<Workspace>,
    tab: Tab,
    scroll: [ScrollHandle; 2],
    tab_focus: [FocusHandle; 2],
    tools_focus: FocusHandle,
    suite_focus: Vec<FocusHandle>,
    expanded: Option<ToolKind>,
    hovered_suite: Option<usize>,
    revealing_suite: bool,
    installing: Option<(usize, insights_tools::downloads::Scope)>,
    scope_focus: [FocusHandle; 2],
}

fn settings_section(id: &'static str) -> gpui_kit::Stateful<gpui_kit::Div> {
    div().id(id).w_full().max_w(px(1040.)).flex_shrink_0()
}

fn section_heading(theme: &Theme, icon: IconName, label: &'static str) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .gap_1p5()
        .child(Icon::new(icon).size_3p5().text_color(theme.primary))
        .child(style::panel_label(theme, label).text_size(px(13.)))
}

impl SettingsPage {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            tab: Tab::General,
            scroll: std::array::from_fn(|_| ScrollHandle::new()),
            tab_focus: std::array::from_fn(|_| cx.focus_handle()),
            tools_focus: cx.focus_handle(),
            suite_focus: insights_tools::downloads::packages()
                .map(|_| cx.focus_handle())
                .collect(),
            expanded: None,
            hovered_suite: None,
            revealing_suite: false,
            installing: None,
            scope_focus: std::array::from_fn(|_| cx.focus_handle()),
        }
    }

    pub(crate) fn showing_tools(&self) -> bool {
        self.tab == Tab::Tools
    }

    pub(crate) fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll[self.tab as usize]
    }

    fn select_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut App) {
        if self.tab != tab {
            self.tab = tab;
            App::notify(cx, self.workspace.entity_id());
        }
        self.hovered_suite = None;
        self.revealing_suite = false;
        self.tab_focus[tab as usize].focus(window, cx);
    }

    pub(crate) fn jump_to(&mut self, section: SettingsSection, window: &mut Window, cx: &mut App) {
        if section == SettingsSection::Preferences {
            self.select_tab(Tab::General, window, cx);
            self.scroll_handle().scroll_to_top_of_item(0);
            return;
        }

        self.select_tab(Tab::Tools, window, cx);
        if let SettingsSection::Tool(kind) = section
            && let Some((index, package)) = insights_tools::downloads::packages()
                .enumerate()
                .find(|(_, p)| p.components.contains(&kind))
        {
            self.expanded = Some(package.kind);
            self.revealing_suite = true;
            self.scroll_handle().scroll_to_top_of_item(index);
            self.suite_focus[index].focus(window, cx);
        } else {
            self.tools_focus.focus(window, cx);
        }
    }

    fn on_tab_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let tab = match event.keystroke.key.as_str() {
            "home" => Tab::General,
            "end" => Tab::Tools,
            "left" | "right" if self.tab == Tab::General => Tab::Tools,
            "left" | "right" => Tab::General,
            _ => return,
        };
        cx.stop_propagation();
        self.select_tab(tab, window, cx);
        cx.notify();
    }

    fn tab_bar(
        &self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let slide = style::control_progress("settings-tab", self.tab == Tab::Tools, window, cx);
        let theme = cx.theme();
        let gap = px(if compact { 2. } else { 5. });
        let tabs = [Tab::General, Tab::Tools];
        let mut text = window.text_style();
        text.font_weight = FontWeight::SEMIBOLD;
        // Measure with the active weight so a change of selection never moves the labels.
        let widths = tabs.map(|tab| {
            let label = tab.label();
            let line = window.text_system().shape_line(
                label.into(),
                px(13.),
                &[text.to_run(label.len())],
                None,
            );
            line.width.ceil() + px(if compact { 20. } else { 24. })
        });
        div()
            .id("settings-tabs")
            .role(Role::TabList)
            .aria_label(t!("ui.common.settings"))
            .relative()
            .h_full()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(gap)
            .on_key_down(cx.listener(Self::on_tab_key))
            .children(tabs.map(|tab| {
                let active = self.tab == tab;
                let id = match tab {
                    Tab::General => "settings-general",
                    Tab::Tools => "settings-tools",
                };
                style::button(id)
                    .role(Role::Tab)
                    .track_focus(&self.tab_focus[tab as usize])
                    .tab_stop(active)
                    .aria_selected(active)
                    .accessibility_label(tab.label())
                    .ghost()
                    .p_0()
                    .w(widths[tab as usize])
                    .h(px(29.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(tab.label()),
                    )
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.select_tab(tab, window, cx);
                        cx.notify();
                    }))
            }))
            .child(
                div()
                    .id("settings-indicator")
                    .test_support()
                    .absolute()
                    .bottom_0()
                    .left(px(5.) + (widths[0] + gap) * slide)
                    .w(widths[0] + (widths[1] - widths[0]) * slide - px(10.))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(theme.primary),
            )
    }

    fn choices<T: Copy + Eq + 'static, const N: usize>(
        &self,
        theme: &Theme,
        id: &'static str,
        options: [(T, impl Into<SharedString>); N],
        selected: T,
        hint: &'static str,
        change: fn(&mut UserPreferences, T),
    ) -> ButtonGroup {
        let workspace = self.workspace.clone();
        let values = options.each_ref().map(|(value, _)| *value);
        let min_width = match id {
            "pref-theme" | "pref-language" | "pref-wheel" => px(70.),
            "pref-unit" => px(54.),
            _ => px(44.),
        };
        ButtonGroup::new(id)
            .compact()
            .p(px(2.))
            .rounded(style::BUTTON_RADIUS)
            .bg(if theme.is_dark() {
                theme.secondary
            } else {
                theme.accent
            })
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
                                .min_w(min_width)
                                .rounded(px(3.))
                                .text_size(TEXT)
                                .text_color(theme.muted_foreground)
                                .when(value == selected, |el| {
                                    el.bg(if theme.is_dark() {
                                        theme.secondary.blend(theme.foreground.opacity(0.14))
                                    } else {
                                        theme.popover
                                    })
                                    .text_color(theme.foreground)
                                    .font_weight(FontWeight::SEMIBOLD)
                                })
                                .when(value != selected, |el| {
                                    el.hover(|s| {
                                        s.text_color(theme.foreground).bg(theme.border.opacity(0.6))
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
            .label(label)
            .on_change(move |&value, window, cx| {
                let _ = workspace.update(cx, |ws, cx| {
                    ws.update_preferences(|prefs| change(prefs, value), window, cx)
                });
            })
    }

    fn preferences(&self, theme: &Theme, ws: &Workspace, compact: bool) -> impl IntoElement {
        let prefs = &ws.prefs;
        let width = px(if compact { 140. } else { 180. });
        let gap = px(if compact { 12. } else { 17. });
        let height = px(if compact { 34. } else { 38. });
        let row = |label| style::property_row(theme, label, Some(width)).h(height);
        let section = |icon, label| {
            div()
                .flex()
                .flex_col()
                .child(section_heading(theme, icon, label))
        };
        let theme_choice = self.choices(
            theme,
            "pref-theme",
            [
                (ThemePreference::Dark, t!("ui.settings.dark")),
                (ThemePreference::Light, t!("ui.settings.light")),
                (ThemePreference::System, t!("ui.settings.system")),
            ],
            prefs.theme,
            t!("ui.settings.apply_this_theme_immediately_and_on"),
            |prefs, mode| prefs.theme = mode,
        );
        let language = self.choices(
            theme,
            "pref-language",
            [
                (Language::SimplifiedChinese, "简体中文"),
                (Language::English, "English"),
                (Language::System, t!("ui.settings.system")),
            ],
            prefs.language,
            t!("ui.settings.change_the_interface_language"),
            |prefs, language| prefs.language = language,
        );
        let fps = self.choices(
            theme,
            "pref-fps",
            ALLOWED_TARGET_FPS.map(|fps| (fps, fps.to_string())),
            prefs.target_fps,
            t!("ui.settings.sets_the_frame_budget_for_the"),
            |prefs, fps| prefs.target_fps = fps,
        );
        let unit = self.choices(
            theme,
            "pref-unit",
            [TimeUnit::Auto, TimeUnit::Ms, TimeUnit::Us].map(|unit| (unit, unit.label())),
            prefs.time_unit,
            t!("ui.settings.display_durations_in_the_timeline"),
            |prefs, unit| prefs.time_unit = unit,
        );
        let wheel = self.choices(
            theme,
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
            t!("ui.docking.inspector"),
            prefs.default_inspector_open,
            |prefs, open| prefs.default_inspector_open = open,
        );
        let analysis = self.toggle(
            "pref-default-bottom",
            t!("ui.settings.analysis_panels"),
            prefs.default_bottom_open,
            |prefs, open| prefs.default_bottom_open = open,
        );

        let clear_ws = self.workspace.clone();
        let cache = &ws.cache_stats;
        settings_section("settings-preferences").py(gap).child(
            div()
                .max_w(px(690.))
                .flex()
                .flex_col()
                .gap(gap)
                .child(
                    section(IconName::PanelsTopLeft, t!("ui.settings.workbench"))
                        .child(row(t!("ui.settings.theme")).child(theme_choice))
                        .child(row(t!("ui.settings.language")).child(language))
                        .child(
                            row(t!("ui.settings.on_launch")).child(
                                div()
                                    .flex()
                                    .gap(px(23.))
                                    .items_center()
                                    .child(inspector)
                                    .child(analysis),
                            ),
                        ),
                )
                .child(
                    section(IconName::Activity, t!("ui.common.timeline"))
                        .child(
                            row(t!("ui.settings.target_fps")).child(fps).child(
                                div()
                                    .id("frame-budget")
                                    .test_support()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .whitespace_nowrap()
                                    .child(format!(
                                        "{:.2} ms",
                                        prefs.frame_budget_ns() as f64 / 1e6
                                    )),
                            ),
                        )
                        .child(row(t!("ui.settings.time_unit")).child(unit))
                        .child(row(t!("ui.settings.mouse_wheel")).child(wheel)),
                )
                .child(
                    div()
                        .border_t_1()
                        .border_color(theme.table_row_border)
                        .pt_2()
                        .child(
                            row(t!("ui.settings.decode_cache"))
                                .child(
                                    div()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_color(theme.muted_foreground)
                                        .mr_2()
                                        .child(format_file_size(cache.bytes)),
                                )
                                .child(
                                    style::button("settings-clear-cache")
                                        .secondary()
                                        .disabled(cache.files == 0)
                                        .label(t!("ui.settings.clear_cache"))
                                        .on_click(move |_, _, cx| {
                                            let _ = clear_ws
                                                .update(cx, |ws, cx| ws.clear_decode_cache(cx));
                                        }),
                                ),
                        ),
                ),
        )
    }
}

impl Focusable for SettingsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.tab_focus[self.tab as usize].clone()
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let viewport = window.viewport_size();
        let compact = viewport.width < px(900.);
        let inset = px(if compact { 20. } else { 32. });
        let tabs = self.tab_bar(compact, window, cx);
        let tools = self.tab == Tab::Tools;
        let mut content = div()
            .id(if tools {
                "tools-scroll"
            } else {
                "preferences-scroll"
            })
            .role(Role::TabPanel)
            .aria_label(self.tab.label())
            .size_full()
            .px(inset)
            .flex()
            .flex_col()
            .items_center()
            .overflow_y_scroll()
            .track_scroll(self.scroll_handle());
        if tools {
            let count = workspace.read(cx).downloads.len();
            for index in 0..count {
                content = content.child(self.tool_row(&workspace, index, window, cx));
            }
        } else {
            content = content.child(self.preferences(
                cx.theme(),
                workspace.read(cx),
                compact || viewport.height < px(540.),
            ));
        }
        let theme = cx.theme();
        let scroll = self.scroll_handle();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_size(TEXT)
            .text_color(theme.foreground)
            .when(tools && self.installing.is_some(), |el| {
                el.on_action(cx.listener(Self::dismiss_install))
            })
            .child(
                div()
                    .px(inset)
                    .flex()
                    .flex_shrink_0()
                    .justify_center()
                    .child(
                        settings_section("settings-header")
                            .h(px(if compact { 43. } else { 48. }))
                            .flex()
                            .items_center()
                            .gap(px(if compact { 17. } else { 26. }))
                            .border_b_1()
                            .border_color(theme.table_row_border)
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t!("ui.common.settings")),
                            )
                            .child(tabs)
                            .when(tools, |el| {
                                el.child(self.tools_header(theme, workspace.read(cx), compact))
                            }),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(content)
                    .vertical_scrollbar(scroll),
            )
            .into_any_element()
    }
}
