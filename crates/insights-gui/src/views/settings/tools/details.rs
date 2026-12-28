use super::{
    DETAIL_INSET, Primary, SettingsPage, Suite, ToolAction, clipped, copy, maintenance, request,
    scope_name,
};
use crate::{
    style,
    workspace::{PathSource, ToolComponent},
};
use gpui_kit::TestSupportExt;
use gpui_kit::{
    App, Context, Div, IntoElement, Pixels, RenderOnce, Role, Window, anchored,
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        switch::Switch,
        theme::Theme,
    },
    deferred, div,
    prelude::*,
    px,
};
use insights_i18n::{t, tf};
use insights_tools::{
    ToolKind,
    downloads::{Action, Instance, PathState},
};
use std::path::Path;

const LINE: Pixels = px(32.);

impl ToolComponent {
    fn path_label(&self) -> Option<PathLabel> {
        let path = self.path.as_deref()?;
        let full = path.display().to_string();
        let caption = if self.source != PathSource::Auto {
            full.clone()
        } else {
            let file = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            // The legacy Trace Processor cache appends a build digest to the file name.
            if self.kind == ToolKind::TraceProcessor
                && let Some((name, hash)) = file.rsplit_once('-')
                && hash.trim_end_matches(".exe").len() == 16
                && hash
                    .trim_end_matches(".exe")
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit())
            {
                format!("{name}…")
            } else {
                file.into_owned()
            }
        };
        Some(PathLabel {
            full,
            caption,
            invalid: self.invalid,
            key: self.kind.environment_variable(),
        })
    }
}

#[derive(IntoElement)]
struct PathLabel {
    key: &'static str,
    full: String,
    caption: String,
    invalid: bool,
}

impl RenderOnce for PathLabel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window.use_keyed_state("tool-path-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        });
        let focus = focus.read(cx);
        let show_path = focus.is_focused(window) && window.last_input_was_keyboard();
        let theme = cx.theme();
        div()
            .id(format!("path-{}", self.key))
            .test_support()
            .role(Role::Label)
            .aria_label(self.full.clone())
            .relative()
            .track_focus(focus)
            .min_w_0()
            .flex_1()
            .font_family(theme.mono_font_family.clone())
            .text_size(style::DETAIL)
            .text_color(if self.invalid {
                theme.warning
            } else {
                theme.muted_foreground
            })
            .focus_visible(|s| s.bg(theme.accent))
            .child(clipped().text_ellipsis_middle().child(self.caption))
            .when(show_path, |el| {
                el.child(
                    div().absolute().left_0().top(px(20.)).child(deferred(
                        anchored().snap_to_window_with_margin(px(8.)).child(
                            style::floating(
                                div()
                                    .id("focused-tool-path")
                                    .test_support()
                                    .role(Role::Tooltip),
                                theme,
                            )
                            .max_w(px(480.))
                            .px_2()
                            .py_1()
                            .text_color(theme.foreground)
                            .child(self.full.clone()),
                        ),
                    )),
                )
            })
            .tooltip(move |window, cx| {
                style::tooltip(self.full.clone(), cx.theme())
                    .max_w(px(480.))
                    .build(window, cx)
            })
    }
}

fn folder_button(id: String, path: &Path, label: &'static str, name: &str) -> Button {
    let path = path.to_owned();
    style::button(id)
        .ghost()
        .w(style::CONTROL)
        .p_0()
        .icon(IconName::FolderOpen)
        .tooltip(label)
        .accessibility_label(format!("{label} · {name}"))
        .on_click(move |_, _, cx| cx.open_with_system(&path))
}

impl SettingsPage {
    pub(super) fn details(&self, suite: &Suite<'_>, cx: &Context<Self>) -> (Div, Pixels) {
        let theme = cx.theme();
        let mut body = div()
            .ml(px(10.))
            .border_l_1()
            .border_color(theme.border)
            .pl(DETAIL_INSET - px(11.))
            .flex()
            .flex_col();
        // Keep the content at its final size during the disclosure animation.
        // Narrow rows put the path on its own line so the file controls still fit.
        let mut height = px(0.);
        for part in &suite.row.components {
            let stacked = suite.narrow && part.path.is_some();
            body = body.child(self.component(part, stacked, theme));
            height += LINE;
            if stacked {
                height += px(22.);
            }
            if part.invalid && part.source == PathSource::Environment {
                height += style::CONTROL;
                body = body.child(
                    div()
                        .h(style::CONTROL)
                        .text_size(style::DETAIL)
                        .text_color(theme.warning)
                        .child(tf!(
                            "ui.settings.fix_environment",
                            key = part.kind.environment_variable()
                        )),
                );
            }
        }
        let status = &suite.row.status;
        if !status.instances.is_empty() {
            body = body.child(style::rule(theme));
            height += px(1.);
            for instance in &status.instances {
                body = body.child(self.installation(suite, instance, theme));
                height += LINE;
            }
        }
        let p = status.package;
        let editing = self
            .installing
            .is_some_and(|(index, _)| index == suite.index);
        let idle = suite.row.running.is_none() && !editing;
        let install = idle
            && p.downloadable()
            && status.instances.len() < 2
            && suite.primary() != Some(Primary::Install);
        let check =
            idle && p.downloadable() && p.update_checkable() && !status.instances.is_empty();
        let website = suite.primary() != Some(Primary::Get);
        let resources = status.command.is_some() || website;
        if install || check || resources {
            let split = suite.narrow && (install || check) && resources;
            let footer = || div().flex().gap_1().items_center().h(LINE);
            let mut line = footer()
                .when(install, |el| {
                    el.child(
                        self.install_button(suite, cx)
                            .ghost()
                            .icon(IconName::Download),
                    )
                })
                .when(check, |el| {
                    let ws = self.workspace.clone();
                    el.child(
                        style::button(("tool-check", suite.index))
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .label(t!("ui.settings.check_tool"))
                            .on_click(move |_, window, cx| {
                                request(&ws, p, ToolAction::Check, window, cx)
                            }),
                    )
                });
            body = body.child(style::rule(theme));
            height += px(1.);
            if split {
                body = body.child(line);
                height += LINE;
                line = footer();
            }
            line = line
                .when_some(status.command, |el, command| {
                    let ws = self.workspace.clone();
                    el.child(
                        style::button(("tool-command", suite.index))
                            .ghost()
                            .icon(IconName::Terminal)
                            .label(t!("ui.settings.copy_command"))
                            .tooltip(command)
                            .on_click(move |_, _, cx| copy(&ws, command, cx)),
                    )
                })
                .when(website, |el| {
                    el.child(
                        style::button(("tool-site", suite.index))
                            .ghost()
                            .icon(IconName::ExternalLink)
                            .label(t!("ui.settings.website"))
                            .tooltip(p.url)
                            .on_click(move |_, _, cx| cx.open_url(p.url)),
                    )
                });
            body = body.child(line);
            height += LINE;
        }
        (body.h(height), height + px(8.))
    }

    fn component(&self, part: &ToolComponent, stacked: bool, theme: &Theme) -> Div {
        let kind = part.kind;
        let name = match kind {
            ToolKind::TraceProcessor => "Trace Processor",
            _ => kind.display_name(),
        };
        let key = kind.environment_variable();
        let choose = self.workspace.clone();
        let reset = self.workspace.clone();
        let controls = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .when_some(part.path.as_deref(), |el, path| {
                let ws = self.workspace.clone();
                let full = path.display().to_string();
                el.child(
                    style::button(format!("copy-{key}"))
                        .ghost()
                        .w(style::CONTROL)
                        .p_0()
                        .icon(IconName::Copy)
                        .tooltip(t!("ui.settings.copy_path"))
                        .accessibility_label(format!("{} · {name}", t!("ui.settings.copy_path")))
                        .on_click(move |_, _, cx| copy(&ws, &full, cx)),
                )
                .when_some(path.parent().filter(|_| !part.invalid), |el, dir| {
                    el.child(folder_button(
                        format!("folder-{key}"),
                        dir,
                        t!("ui.settings.open_containing"),
                        name,
                    ))
                })
            })
            .when(part.source == PathSource::Saved, |el| {
                el.child(
                    style::button(format!("reset-{key}"))
                        .ghost()
                        .w(style::CONTROL)
                        .p_0()
                        .icon(IconName::RotateCcw)
                        .tooltip(t!("ui.settings.reset"))
                        .accessibility_label(tf!("ui.settings.reset_executable", v = name))
                        .on_click(move |_, _, cx| {
                            let _ = reset.update(cx, |ws, cx| ws.set_tool_path(kind, None, cx));
                        }),
                )
            })
            .when(part.source != PathSource::Environment, |el| {
                el.child(
                    style::button(format!("choose-{key}"))
                        .ghost()
                        .text_color(theme.primary)
                        .min_w(px(64.))
                        .label(if part.invalid {
                            t!("ui.settings.reselect")
                        } else if part.path.is_some() {
                            t!("ui.settings.change")
                        } else {
                            t!("ui.settings.choose")
                        })
                        .accessibility_label(tf!("ui.settings.choose_executable", v = name))
                        .on_click(move |_, _, cx| {
                            let _ = choose.update(cx, |ws, cx| ws.choose_tool_path(kind, cx));
                        }),
                )
            });
        let title = clipped().w(px(179.)).child(name);
        let line = div()
            .h(LINE)
            .flex()
            .items_center()
            .gap_1()
            .child(title)
            .when(!stacked, |el| el.children(part.path_label()))
            .when(stacked || part.path.is_none(), |el| {
                el.child(div().flex_1().min_w_0().when(
                    kind == ToolKind::RenderDocPython && part.path.is_none(),
                    |el| {
                        el.child(
                            div()
                                .id("python-optional")
                                .text_size(style::DETAIL)
                                .text_color(theme.muted_foreground)
                                .child(t!("ui.settings.optional"))
                                .tooltip(|window, cx| {
                                    style::tooltip(t!("ui.settings.python_hint"), cx.theme())
                                        .build(window, cx)
                                }),
                        )
                    },
                ))
            })
            .child(controls);
        div()
            .flex_shrink_0()
            .child(div().id(key).child(line).when(stacked, |el| {
                el.child(div().h(px(22.)).flex().children(part.path_label()))
            }))
    }

    fn installation(&self, suite: &Suite<'_>, instance: &Instance, theme: &Theme) -> Div {
        let row = suite.row;
        let p = row.status.package;
        let scope = instance.scope;
        let multiple = row.status.instances.len() > 1;
        let active = multiple
            && suite.row.components.iter().any(|part| {
                !part.invalid
                    && part
                        .path
                        .as_ref()
                        .is_some_and(|path| path.starts_with(&instance.directory))
            });
        let busy = row.running.is_some()
            || self
                .installing
                .is_some_and(|(index, _)| index == suite.index);
        let path_label = match instance.path {
            PathState::Partial => t!("ui.settings.path_partial"),
            PathState::Preexisting => t!("ui.settings.path_existing"),
            PathState::Unavailable => t!("ui.settings.path_unavailable"),
            _ => t!("ui.settings.terminal"),
        };
        let can_toggle = matches!(instance.path, PathState::On | PathState::Partial)
            || (instance.path == PathState::Off && instance.healthy);
        let directory = instance.directory.display().to_string();
        let mut caption = format!("{} · {}", scope_name(scope), instance.version);
        if active {
            caption.push_str(&format!(" · {}", t!("ui.settings.active_install")));
        }
        let ws = self.workspace.clone();
        let remove = self.workspace.clone();
        let action = maintenance(instance, row.latest.as_deref());
        let keep_primary = !multiple && matches!(suite.primary(), Some(Primary::Maintain(..)));
        div()
            .h(LINE)
            .flex()
            .items_center()
            .gap_1()
            .child(
                clipped()
                    .flex_1()
                    .id(format!("{}-{scope:?}-dir", p.folder))
                    .text_color(if instance.healthy {
                        theme.muted_foreground
                    } else {
                        theme.warning
                    })
                    .child(caption.clone())
                    .tooltip(move |window, cx| {
                        style::tooltip(format!("{caption}\n{directory}"), cx.theme())
                            .build(window, cx)
                    }),
            )
            .child(
                Switch::new(format!("{}-{scope:?}-terminal", p.folder))
                    .xsmall()
                    .checked(matches!(
                        instance.path,
                        PathState::On | PathState::Partial | PathState::Preexisting
                    ))
                    .disabled(busy || !can_toggle)
                    .label(if suite.narrow {
                        t!("ui.settings.terminal")
                    } else {
                        path_label
                    })
                    .tooltip(path_label)
                    .accessibility_label(format!(
                        "{} · {} · {path_label}",
                        p.name,
                        scope_name(scope)
                    ))
                    .on_change(move |&enable, window, cx| {
                        request(
                            &ws,
                            p,
                            ToolAction::Manage(scope, Action::Terminal(enable)),
                            window,
                            cx,
                        );
                    }),
            )
            .child(folder_button(
                format!("{}-{scope:?}-folder", p.folder),
                &instance.directory,
                t!("ui.settings.open_folder"),
                scope_name(scope),
            ))
            .when(!keep_primary, |el| {
                let ws = self.workspace.clone();
                let label = action.unwrap_or_else(|| t!("ui.settings.reinstall"));
                el.child(
                    style::button(format!("{}-{scope:?}-install", p.folder))
                        .ghost()
                        .px_1p5()
                        .disabled(busy)
                        .label(label)
                        .accessibility_label(format!("{label} {} · {}", p.name, scope_name(scope)))
                        .when(action.is_some(), |b| b.text_color(theme.primary))
                        .on_click(move |_, window, cx| {
                            request(
                                &ws,
                                p,
                                ToolAction::Manage(scope, Action::Install),
                                window,
                                cx,
                            );
                        }),
                )
            })
            .child(
                style::button(format!("{}-{scope:?}-remove", p.folder))
                    .ghost()
                    .px_1p5()
                    .text_color(theme.danger)
                    .disabled(busy)
                    .label(t!("ui.settings.uninstall_options"))
                    .accessibility_label(format!(
                        "{} {} · {}",
                        t!("ui.settings.uninstall"),
                        p.name,
                        scope_name(scope)
                    ))
                    .on_click(move |_, window, cx| {
                        request(
                            &remove,
                            p,
                            ToolAction::Manage(scope, Action::Uninstall),
                            window,
                            cx,
                        );
                    }),
            )
    }
}
