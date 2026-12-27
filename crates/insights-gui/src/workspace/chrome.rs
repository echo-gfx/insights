//! Workspace shell chrome: left activity rail, welcome screen, and status bar.

use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::{
    Anchor, AnimationExt, ClickEvent, Context, Div, ExternalPaths, FontWeight, IntoElement, div,
    prelude::*, px,
};
use insights_i18n::{t, tf, tr};

use crate::session::{format_count, format_duration, format_source};
use crate::style;
use crate::views::SettingsSection;

use super::{AppPage, Workspace};

impl Workspace {
    pub(super) fn render_activity_rail(&self, expansion: f32, cx: &mut Context<Self>) -> Div {
        let colors = style::ChromeStyle::new(cx.theme());
        let width = style::RAIL_WIDTH + (style::SIDEBAR_WIDTH - style::RAIL_WIDTH) * expansion;
        let item = |id: &'static str,
                    page: Option<AppPage>,
                    icon,
                    title: &'static str,
                    hint: &'static str| {
            let active = page == Some(self.page);
            let marked = page == Some(AppPage::Compare) && self.comparison.is_some();
            let icon = div()
                .debug_selector(|| format!("{id}-icon"))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.))
                .flex_shrink_0()
                .child(Icon::new(icon).size(px(18.)))
                .when(marked, |el| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(3.))
                            .top(px(3.))
                            .size(px(6.))
                            .rounded_full()
                            .bg(colors.accent),
                    )
                });
            div()
                .group(id)
                .relative()
                .flex_shrink_0()
                .w(width)
                .h(px(40.))
                .child(
                    Button::new(id)
                        .ghost()
                        .size_full()
                        .p_0()
                        .bg(gpui_kit::transparent_black())
                        .when(page.is_some(), |button| button.aria_selected(active))
                        .accessibility_label(hint)
                        .tooltip(hint)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .w(width - style::RAIL_ITEM_MARGIN * 2)
                                .overflow_hidden()
                                .rounded(style::SURFACE_RADIUS)
                                .text_color(colors.secondary)
                                .when(active, |el| {
                                    el.bg(colors.selected).text_color(colors.accent)
                                })
                                .when(!active, |el| {
                                    el.group_hover(id, |s| {
                                        s.bg(colors.hover).text_color(colors.text)
                                    })
                                })
                                .child(icon)
                                .when(expansion > 0., |el| {
                                    el.child(
                                        div()
                                            .debug_selector(|| format!("{id}-title"))
                                            .flex_shrink_0()
                                            .ml_1()
                                            .whitespace_nowrap()
                                            .text_size(style::TEXT)
                                            .opacity(expansion)
                                            .child(title),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |ws, _, window, cx| match page {
                            Some(AppPage::Settings) => {
                                ws.open_settings(SettingsSection::Preferences, window, cx)
                            }
                            Some(page) => ws.navigate(page, window, cx),
                            None => ws.toggle_theme(window, cx),
                        })),
                )
                .when(active, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(1.))
                            .w(px(3.))
                            .rounded(px(1.5))
                            .bg(colors.accent)
                            .with_animation(
                                ("rail-indicator", self.page as usize),
                                style::enter_animation(cx.theme()),
                                |bar, t| bar.top(px(20. - 9. * t)).h(px(18. * t)),
                            ),
                    )
                })
        };
        let dark = cx.theme().is_dark();
        div()
            .relative()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .py_1p5()
            .gap_1()
            .bg(colors.bar)
            // Overlay the separator so it cannot shift the icon center by half a pixel.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(1.))
                    .bg(colors.border),
            )
            .child(item(
                "rail-timeline",
                Some(AppPage::Workspace),
                IconName::SquareActivity,
                t!("ui.common.timeline"),
                t!("ui.workspace.timeline_ctrl_1"),
            ))
            .child(item(
                "rail-compare",
                Some(AppPage::Compare),
                IconName::GitCompare,
                tr("Compare"),
                t!("ui.workspace.compare_ctrl_2"),
            ))
            .child(div().flex_1())
            .child(item(
                "toggle-theme-btn",
                None,
                if dark { IconName::Sun } else { IconName::Moon },
                t!("ui.settings.theme"),
                if dark {
                    t!("ui.workspace.switch_to_light_theme")
                } else {
                    t!("ui.workspace.switch_to_dark_theme")
                },
            ))
            .child(item(
                "rail-settings",
                Some(AppPage::Settings),
                IconName::Settings,
                t!("ui.common.settings"),
                t!("ui.workspace.settings_ctrl"),
            ))
    }

    pub(super) fn render_welcome(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = style::ChromeStyle::panel_theme(cx.theme());
        let colors = style::ChromeStyle::new(cx.theme());
        let prompt = self
            .active_load()
            .map(|(_, label)| label.to_owned())
            .unwrap_or_else(|| t!("ui.workspace.drop_a_trace_or_manifest_here_or").into());
        let accent = colors.accent;
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(30.))
                    .rounded(style::SURFACE_RADIUS)
                    .bg(colors.selected)
                    .child(Icon::new(IconName::Activity).size_5().text_color(accent)),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Echo Insights"),
            );
        let buttons = div().flex().gap_2().child(
            style::button("welcome-open-trace")
                .primary()
                .icon(IconName::FolderOpen)
                .label(t!("ui.common.open_trace"))
                .on_click(cx.listener(|this, _, window, cx| this.open_trace(false, window, cx))),
        );
        let drop_area = div()
            .id("drop-capture")
            .flex_shrink_0()
            .p(style::INSET)
            .flex()
            .flex_col()
            .gap_2()
            .items_center()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .drag_over::<ExternalPaths>(move |s, _, _, _| {
                s.bg(accent.opacity(0.08)).border_color(accent)
            })
            .child(title)
            .child(
                div()
                    .text_size(style::TEXT)
                    .text_color(theme.muted_foreground)
                    .max_w_full()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(prompt),
            )
            .child(buttons);
        let recent = self
            .prefs
            .recent_files
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, path)| {
                let filename = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let folder = path.parent().unwrap_or(Path::new("")).display().to_string();
                let extension = path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_uppercase();
                let badge = div()
                    .text_size(style::DETAIL)
                    .w(px(62.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(accent)
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(extension);
                let file = div()
                    .w(px(196.))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis_middle()
                    .child(filename);
                let directory = div()
                    .flex_1()
                    .min_w_0()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(style::DETAIL)
                    .text_color(theme.muted_foreground)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis_middle()
                    .child(folder);
                div()
                    .id(("recent-file", i))
                    .h(style::ROW)
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .cursor_pointer()
                    .rounded(style::BUTTON_RADIUS)
                    .hover(|s| s.bg(theme.accent))
                    .tooltip({
                        let full = path.display().to_string();
                        move |window, cx| {
                            style::tooltip(full.clone(), cx.theme())
                                .max_w(px(540.))
                                .build(window, cx)
                        }
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.load_path(path.clone(), false, cx)
                    }))
                    .child(badge)
                    .child(file)
                    .child(directory)
            });
        let content = div()
            .w(px(548.))
            .max_h_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(drop_area)
            .when(!self.prefs.recent_files.is_empty(), |el| {
                el.child(style::panel_label(&theme, t!("ui.common.recent_files")))
                    .child(
                        div()
                            .id("recent-list")
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .children(recent),
                    )
            });
        div()
            .id("welcome")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme.background)
            .child(content)
    }

    pub(super) fn render_status_bar(
        &mut self,
        _window_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = style::ChromeStyle::panel_theme(cx.theme());
        let colors = style::ChromeStyle::new(cx.theme());
        let time_unit = self.prefs.time_unit;
        let duration_ns = self
            .base
            .session
            .end_ns
            .saturating_sub(self.base.session.start_ns) as f64;
        let compare = self.page == AppPage::Compare;
        let selection_path = match self.page {
            AppPage::Workspace => self.selection.as_ref(),
            AppPage::Compare => self.pair.selected.as_ref(),
            AppPage::Settings => None,
        }
        .map(|key| format!("{} · {}", tr(key.domain.label()), key.path.join(" / ")));
        let active_load = self
            .active_load()
            .map(|(side, label)| (side, label.to_owned()));
        let busy = self.is_busy();
        let context_text = if let Some(msg) = self
            .status_message
            .clone()
            .or_else(|| active_load.as_ref().map(|(_, label)| label.clone()))
        {
            msg
        } else if compare {
            if self.pair.loading {
                t!("ui.workspace.computing_comparison").into()
            } else if self.pair.locating {
                t!("ui.workspace.locating_representative_slices").into()
            } else if self.pair.scope.is_some() {
                t!("ui.workspace.shared_selection").into()
            } else if self.pair.anchors.is_none() {
                t!("ui.workspace.independent_captures").into()
            } else if self.pair.locked {
                t!("ui.workspace.manual_alignment").into()
            } else {
                t!("ui.workspace.full_captures_marker_start").into()
            }
        } else if !self.has_loaded_session {
            t!("ui.workspace.ready").into()
        } else {
            format!(
                "{} · {}",
                format_source(self.base.session.source_format),
                format_duration(duration_ns, time_unit)
            )
        };
        let fps_text = if self.base.frame_stats.frame_count > 0 {
            format!(" · {:.1} fps", self.base.frame_stats.avg_fps)
        } else {
            String::new()
        };
        let shortcuts_groups: Vec<(&'static str, Vec<(&'static str, &'static str)>)> = vec![
            (
                t!("ui.common.timeline"),
                vec![
                    (
                        t!("ui.workspace.scroll_ctrl_scroll"),
                        t!("ui.workspace.zoom_around_cursor"),
                    ),
                    (
                        t!("ui.workspace.left_drag_middle_drag"),
                        t!("ui.workspace.pan_horizontally"),
                    ),
                    (
                        t!("ui.workspace.two_finger_swipe_x"),
                        t!("ui.workspace.pan_horizontally"),
                    ),
                    (
                        t!("ui.workspace.track_column_scroll"),
                        t!("ui.workspace.scroll_tracks_vertically"),
                    ),
                    (
                        t!("ui.workspace.shift_drag"),
                        t!("ui.workspace.measure_time_range"),
                    ),
                    (
                        t!("ui.workspace.double_click_slice"),
                        t!("ui.workspace.focus_slice_range"),
                    ),
                    ("W / S · A / D · F", t!("ui.workspace.zoom_pan_fit_all")),
                ],
            ),
            (
                t!("ui.common.workspace"),
                vec![
                    ("Ctrl+Shift+P", t!("ui.workspace.commands_layouts")),
                    ("Ctrl+Enter", t!("ui.common.open_associated_capture")),
                    ("Ctrl+Shift+C", t!("ui.common.copy_debug_context")),
                    (
                        "Ctrl+F / F3 / Shift+F3",
                        t!("ui.workspace.find_step_slices"),
                    ),
                    ("Esc", t!("ui.workspace.clear_search_measure_selection")),
                    (
                        "Ctrl+B / Ctrl+J / Ctrl+I",
                        t!("ui.workspace.toggle_sidebar_drawer_inspector"),
                    ),
                    (
                        "Ctrl+1 / 2 · Ctrl+,",
                        t!("ui.workspace.switch_views_settings"),
                    ),
                    (
                        "Ctrl+O / Ctrl+Shift+O",
                        t!("ui.workspace.open_trace_compare"),
                    ),
                ],
            ),
        ];

        div()
            .h(style::CONTROL)
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px(style::INSET)
            .bg(colors.bar)
            .border_t_1()
            .border_color(colors.border)
            .text_size(style::DETAIL)
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .when(busy, |row| {
                        row.child(Spinner::new().with_size(px(14.)).color(colors.accent))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(context_text),
                    )
                    .when_some(active_load.map(|(side, _)| side), |this, side| {
                        this.child(
                            Button::new("cancel-load-btn")
                                .ghost()
                                .xsmall()
                                .label(t!("ui.load.cancel"))
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    ws.cancel_load(side, cx);
                                })),
                        )
                    })
                    .when_some(
                        self.pending_tp_retry.as_ref().and_then(|_| {
                            self.downloads.iter().find(|row| {
                                row.status.package.kind == insights_tools::ToolKind::TraceProcessor
                            })
                        }),
                        |this, row| {
                            use insights_tools::downloads::{Action, Scope};
                            let package = row.status.package;
                            let install = package.downloadable()
                                && row.error.is_none()
                                && row.saved_path(package.kind).is_none()
                                && package.kind.environment_path().is_none()
                                && row.status.instances.is_empty()
                                && row.running.is_none();
                            this.child(
                                Button::new("download-trace-processor-btn")
                                    .primary()
                                    .xsmall()
                                    .label(if install {
                                        t!("ui.load.download_trace_processor")
                                    } else {
                                        t!("ui.settings.external_tools")
                                    })
                                    .on_click(cx.listener(move |ws, _, window, cx| {
                                        if install {
                                            ws.manage_tool(
                                                package,
                                                super::ToolAction::Manage(
                                                    Scope::User,
                                                    Action::Install,
                                                ),
                                                cx,
                                            );
                                        } else {
                                            ws.open_settings(
                                                super::SettingsSection::Tool(package.kind),
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            )
                        },
                    )
                    .when_some(selection_path, |this, path| {
                        this.child(
                            div()
                                .max_w(px(320.))
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(theme.cyan)
                                .child(format!("◈ {path}")),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .whitespace_nowrap()
                            .child(if compare && let Some(head) = &self.comparison {
                                tf!(
                                    "ui.workspace.base_f_head_f",
                                    p0 = self.base.session.frames.len(),
                                    p1 = format_duration(duration_ns, time_unit),
                                    p2 = head.session.frames.len(),
                                    p3 = format_duration(
                                        head.session.end_ns.saturating_sub(head.session.start_ns)
                                            as f64,
                                        time_unit
                                    )
                                )
                            } else if self.has_loaded_session {
                                tf!(
                                    "ui.workspace.slices_tracks_frames",
                                    p0 = format_count(self.base.session.total_slice_count() as u64),
                                    p1 = self.base.session.tracks.len(),
                                    p2 = self.base.session.frames.len(),
                                    fps_text = fps_text
                                )
                            } else {
                                t!("ui.workspace.ctrl_shift_p_commands").to_owned()
                            }),
                    )
                    .child(
                        Popover::new("shortcuts-popover")
                            .appearance(false)
                            .anchor(Anchor::BottomRight)
                            .trigger(
                                Button::new("shortcuts-help-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::CircleQuestionMark)
                                    .tooltip(t!("ui.workspace.keyboard_mouse_shortcuts")),
                            )
                            .content(move |_, _, cx| {
                                let t = style::ChromeStyle::panel_theme(cx.theme());
                                let content = div().w(px(320.)).flex().flex_col().gap_2().children(
                                    shortcuts_groups.iter().map(|(heading, items)| {
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(style::DETAIL)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.muted_foreground)
                                                    .child(*heading),
                                            )
                                            .children(items.iter().map(|(key, desc)| {
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_2()
                                                    .text_size(style::DETAIL)
                                                    .child(
                                                        div()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded(t.radius)
                                                            .bg(t.muted)
                                                            .font_family(t.mono_font_family.clone())
                                                            .text_size(style::DETAIL)
                                                            .text_color(t.foreground)
                                                            .whitespace_nowrap()
                                                            .child(*key),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(t.muted_foreground)
                                                            .text_right()
                                                            .whitespace_nowrap()
                                                            .child(*desc),
                                                    )
                                            }))
                                    }),
                                );
                                style::popup(
                                    "shortcuts-help-enter",
                                    style::floating(div(), &t)
                                        .debug_selector(|| "shortcuts-help".into())
                                        .p_2()
                                        .child(content),
                                    px(10.),
                                    &t,
                                )
                            }),
                    ),
            )
    }
}
