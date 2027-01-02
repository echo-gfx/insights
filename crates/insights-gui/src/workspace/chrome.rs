//! Workspace shell chrome: left activity rail, welcome screen, and status bar.

use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::component::{Icon, Placement, Sizable};
use gpui_kit::{
    Action, Anchor, ClickEvent, Context, Div, ExternalPaths, FontWeight, IntoElement, Role,
    TestSupportExt, Window, div, prelude::*, px,
};
use insights_i18n::{t, tf, tr};

use crate::actions::{GoCompare, GoHome, GoSettings, GoWorkspace, WORKSPACE_CONTEXT};
use crate::session::{format_count, format_duration, format_source};
use crate::style;
use crate::views::SettingsSection;

use super::{AppPage, Workspace};

impl Workspace {
    pub(super) fn load_error_bar(
        &self,
        side: usize,
        failure: &super::load::LoadFailure,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let path = failure.request.path.as_deref().expect("failed file load");
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let title = tf!("ui.load.cannot_open", name = name);
        let details = format!("{}\n{:#}", path.display(), failure.error);
        let target = failure.request.target;
        div()
            .id(("load-error", side))
            .h(px(36.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px(style::INSET)
            .text_size(style::TEXT)
            .text_color(theme.foreground)
            .bg(theme.danger.opacity(0.08))
            .border_b_1()
            .border_color(theme.danger.opacity(0.2))
            .child(
                Icon::new(IconName::CircleAlert)
                    .size_4()
                    .text_color(theme.danger),
            )
            .child(
                div()
                    .id("load-error-details")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .max_w(gpui_kit::relative(0.58))
                            .overflow_hidden()
                            .text_ellipsis_middle()
                            .whitespace_nowrap()
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(theme.muted_foreground)
                            .child(failure.reason()),
                    )
                    .tooltip(move |window, cx| {
                        style::tooltip(details.clone(), cx.theme())
                            .max_w(px(540.))
                            .build(window, cx)
                    }),
            )
            .child(
                style::button(("load-retry", side))
                    .ghost()
                    .label(t!("ui.load.retry"))
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        if let Some(failure) = ws.load_failures[side].take() {
                            ws.start_load(failure.request, cx);
                        }
                    })),
            )
            .child(
                style::button(("load-choose", side))
                    .secondary()
                    .label(t!("ui.load.choose_another"))
                    .on_click(cx.listener(move |ws, _, _, cx| ws.spawn_trace_load(target, cx))),
            )
            .child(
                style::button(("load-dismiss", side))
                    .ghost()
                    .size(style::CONTROL)
                    .p_0()
                    .icon(IconName::X)
                    .accessibility_label(t!("ui.load.dismiss"))
                    .tooltip(t!("ui.load.dismiss"))
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.load_failures[side] = None;
                        cx.notify();
                    })),
            )
    }

    pub(super) fn render_activity_rail(
        &self,
        expansion: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let selection = [
            AppPage::Home,
            AppPage::Workspace,
            AppPage::Compare,
            AppPage::Settings,
        ]
        .map(|page| {
            style::control_progress(
                (page as usize, "rail-selection"),
                self.page == page,
                window,
                cx,
            )
        });
        let theme = cx.theme();
        let width = style::RAIL_WIDTH + (style::SIDEBAR_WIDTH - style::RAIL_WIDTH) * expansion;
        let item =
            |id: &'static str, page: AppPage, icon, title: &'static str, action: &dyn Action| {
                let active = page == self.page;
                let progress = selection[page as usize];
                let icon = div()
                    .debug_selector(|| format!("{id}-icon"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(style::RAIL_WIDTH - style::RAIL_ITEM_MARGIN * 2)
                    .flex_shrink_0()
                    .text_color(
                        theme
                            .muted_foreground
                            .blend(theme.sidebar_primary.opacity(progress)),
                    )
                    .child(Icon::new(icon).size(px(18.)));
                // The whole row accepts clicks. Only the inset content paints pointer feedback.
                let row = div()
                    .id("rail-content")
                    .flex()
                    .items_center()
                    .w(width - style::RAIL_ITEM_MARGIN * 2)
                    .overflow_hidden()
                    .rounded(theme.radius_lg)
                    .group_hover(id, |s| s.bg(theme.accent))
                    .group_active(id, |s| s.bg(theme.sidebar_accent))
                    .child(icon)
                    .when(expansion > 0., |el| {
                        // Reveal a fixed layout so the shortcuts don't slide as the rail opens.
                        let labels = div()
                            .flex()
                            .flex_shrink_0()
                            .w(style::SIDEBAR_WIDTH - style::RAIL_WIDTH)
                            .items_center()
                            .justify_between()
                            .pl_1()
                            .pr_1p5()
                            .gap_1()
                            .whitespace_nowrap()
                            .opacity(expansion)
                            .child(
                                div()
                                    .debug_selector(|| format!("{id}-title"))
                                    .min_w_0()
                                    .text_ellipsis()
                                    .text_size(style::TEXT)
                                    .when(active, |el| el.font_weight(FontWeight::MEDIUM))
                                    .child(title),
                            );
                        let key = Kbd::binding_for_action(action, Some(WORKSPACE_CONTEXT), window);
                        el.child(labels.when_some(key, |el, key| {
                            el.child(
                                div()
                                    .debug_selector(|| format!("{id}-shortcut"))
                                    .flex_shrink_0()
                                    .text_size(style::DETAIL)
                                    .text_color(theme.muted_foreground)
                                    .child(key.appearance(false)),
                            )
                        }))
                    });
                let button = Button::new(id)
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .foreground(
                                theme
                                    .muted_foreground
                                    .blend(theme.foreground.opacity(progress)),
                            )
                            .hover_foreground(theme.foreground),
                    )
                    .size_full()
                    .p_0()
                    .aria_selected(active)
                    .accessibility_label(title)
                    .when(expansion == 0., |button| {
                        button
                            .tooltip_with_action(title, action, Some(WORKSPACE_CONTEXT))
                            .tooltip_placement(Placement::Right)
                    })
                    .child(row)
                    .on_click(cx.listener(move |ws, _, window, cx| match page {
                        AppPage::Settings => {
                            ws.open_settings(SettingsSection::Preferences, window, cx)
                        }
                        page => ws.navigate(page, window, cx),
                    }));
                div()
                    .group(id)
                    .relative()
                    .flex_shrink_0()
                    .w(width)
                    .h(px(40.))
                    .child(button)
                    .when(progress > 0., |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(1.))
                                .top(px(10.))
                                .w(px(2.))
                                .h(px(20.))
                                .rounded(px(1.))
                                .bg(theme.sidebar_primary.opacity(progress)),
                        )
                    })
            };
        div()
            .relative()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .py_1()
            .bg(theme.sidebar)
            // Overlay the separator so it cannot shift the icon center by half a pixel.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(1.))
                    .bg(theme.sidebar_border),
            )
            .child(item(
                "rail-home",
                AppPage::Home,
                IconName::House,
                t!("ui.live.home"),
                &GoHome,
            ))
            .child(item(
                "rail-timeline",
                AppPage::Workspace,
                IconName::SquareActivity,
                t!("ui.common.timeline"),
                &GoWorkspace,
            ))
            .child(item(
                "rail-compare",
                AppPage::Compare,
                IconName::GitCompare,
                tr("Compare"),
                &GoCompare,
            ))
            .child(div().flex_1())
            .child(item(
                "rail-settings",
                AppPage::Settings,
                IconName::Settings,
                t!("ui.common.settings"),
                &GoSettings,
            ))
    }

    pub(super) fn render_welcome(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let prompt = self
            .active_load()
            .map(|(_, label)| label.to_owned())
            .unwrap_or_else(|| t!("ui.workspace.drop_a_trace_or_manifest_here_or").into());
        let accent = theme.primary;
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
                    .bg(theme.sidebar_accent)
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
            .id("welcome-content")
            .overflow_y_scrollbar()
            .w(px(548.))
            .max_h_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(drop_area)
            .when(self.page == AppPage::Home, |el| {
                el.child(self.discovery_panel(cx))
            })
            .when(!self.prefs.recent_files.is_empty(), |el| {
                el.child(style::panel_label(theme, t!("ui.common.recent_files")))
                    .child(div().id("recent-list").flex_shrink_0().children(recent))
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
        let theme = cx.theme();
        let time_unit = self.prefs.time_unit;
        let slot = if self.page == AppPage::Workspace {
            self.active_slot()
        } else {
            &self.base
        };
        let duration_ns = slot.session.end_ns.saturating_sub(slot.session.start_ns) as f64;
        let compare = self.page == AppPage::Compare;
        let selection_path = match self.page {
            AppPage::Workspace => self.selection.as_ref(),
            AppPage::Compare => self.pair.selected.as_ref(),
            AppPage::Home | AppPage::Settings => None,
        }
        .map(|key| format!("{} · {}", tr(key.domain.label()), key.path.join(" / ")));
        let active_load = self
            .active_load()
            .map(|(side, label)| (side, label.to_owned()));
        // The tools page already shows a single check indicator and per-download progress.
        let tools_visible =
            self.page == AppPage::Settings && self.settings.read(cx).showing_tools();
        let active_tool = self.downloads.iter().find(|row| {
            !tools_visible && matches!(row.running, Some((super::ToolAction::Manage(..), _)))
        });
        let checks = self.update_checks.as_ref().filter(|_| !tools_visible);
        let busy = active_load.is_some()
            || (compare && (self.pair.loading || self.pair.locating))
            || active_tool.is_some()
            || checks.is_some_and(|c| c.show_spinner);
        let context_text = if let Some((_, label)) = &active_load {
            label.clone()
        } else if let Some(row) = active_tool
            && let Some(activity) = row.activity()
        {
            format!("{} · {activity}", row.status.package.name)
        } else if let Some(checks) = checks {
            format!(
                "{}  {} / {}",
                t!("ui.settings.checking"),
                checks.done,
                checks.total
            )
        } else if self.page == AppPage::Workspace
            && let Some(live) = &self.live
        {
            live.status_text(self.status_message.as_deref())
        } else if let Some(msg) = &self.status_message {
            msg.clone()
        } else if let Some(warning) = match self.page {
            AppPage::Workspace => slot.viewer_warning(),
            AppPage::Compare => slot
                .viewer_warning()
                .or_else(|| self.comparison.as_ref()?.viewer_warning()),
            AppPage::Home | AppPage::Settings => None,
        } {
            warning.to_owned()
        } else if compare {
            if self.pair.loading {
                t!("ui.workspace.computing_comparison").into()
            } else if self.pair.locating {
                t!("ui.workspace.locating_representative_slices").into()
            } else if self.pair.pending[0].is_some() {
                t!("ui.compare.pick_head").into()
            } else if self.pair.pending[1].is_some() {
                t!("ui.compare.pick_base").into()
            } else if self.pair.scope.is_some() {
                t!("ui.workspace.shared_selection").into()
            } else if self.pair.anchors.is_none() {
                t!("ui.workspace.independent_captures").into()
            } else if self.pair.locked {
                t!("ui.workspace.manual_alignment").into()
            } else {
                t!("ui.workspace.full_captures_marker_start").into()
            }
        } else if matches!(self.page, AppPage::Home | AppPage::Settings) || !self.has_loaded_session
        {
            t!("ui.workspace.ready").into()
        } else {
            format!(
                "{} · {}",
                format_source(slot.session.source_format),
                format_duration(duration_ns, time_unit)
            )
        };
        let fps_text = if slot.frame_stats.frame_count > 0 {
            format!(" · {:.1} fps", slot.frame_stats.avg_fps)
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
                    ("Ctrl+Alt+O", t!("ui.sources.add")),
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
            .bg(theme.title_bar)
            .border_t_1()
            .border_color(theme.border)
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
                        row.child(Spinner::new().with_size(px(14.)).color(theme.primary))
                    })
                    .child(
                        div()
                            .id("workspace-status")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(context_text.clone())
                            .tooltip({
                                let details = context_text.clone();
                                move |window, cx| {
                                    style::tooltip(details.clone(), cx.theme())
                                        .max_w(px(540.))
                                        .build(window, cx)
                                }
                            })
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
                    .when(
                        !tools_visible && !self.pending_tp_retries.is_empty(),
                        |el| {
                            el.child(
                                Button::new("configure-perfetto")
                                    .primary()
                                    .xsmall()
                                    .label(t!("ui.load.configure_perfetto"))
                                    .on_click(cx.listener(|ws, _, window, cx| {
                                        ws.open_settings(
                                            SettingsSection::Tool(
                                                insights_tools::ToolKind::TraceProcessor,
                                            ),
                                            window,
                                            cx,
                                        );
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
                                .text_color(theme.primary)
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
                    .when(
                        matches!(self.page, AppPage::Compare | AppPage::Workspace)
                            && self.has_loaded_session,
                        |row| {
                            row.child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .whitespace_nowrap()
                                    .child(if compare && let Some(head) = &self.comparison {
                                        tf!(
                                            "ui.workspace.base_f_head_f",
                                            p0 = slot.session.frames.len(),
                                            p1 = format_duration(duration_ns, time_unit),
                                            p2 = head.session.frames.len(),
                                            p3 = format_duration(
                                                head.session
                                                    .end_ns
                                                    .saturating_sub(head.session.start_ns)
                                                    as f64,
                                                time_unit
                                            )
                                        )
                                    } else if let Some((events, samples)) = slot.jfr_counts() {
                                        let counters: usize =
                                            slot.session.counters.iter().map(|c| c.len()).sum();
                                        tf!(
                                            "ui.sources.totals",
                                            spans = format_count(events as u64),
                                            samples = format_count(samples as u64),
                                            counters = format_count(counters as u64)
                                        )
                                    } else {
                                        tf!(
                                            "ui.workspace.slices_tracks_frames",
                                            p0 = format_count(
                                                slot.session.total_slice_count() as u64
                                            ),
                                            p1 = slot.session.tracks.len(),
                                            p2 = slot.session.frames.len(),
                                            fps_text = fps_text
                                        )
                                    }),
                            )
                        },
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
                                let t = cx.theme();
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
                                    style::floating(div(), t)
                                        .debug_selector(|| "shortcuts-help".into())
                                        .p_2()
                                        .child(content),
                                    px(4.),
                                    t,
                                )
                            }),
                    ),
            )
    }
}
