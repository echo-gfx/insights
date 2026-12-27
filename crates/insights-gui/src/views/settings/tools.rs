use super::{SettingsPage, section_heading, settings_section};
use crate::{
    style::{self, ChromeStyle, DETAIL, ROW},
    workspace::{ToolAction, ToolRow, Workspace},
};
use gpui_kit::{
    Anchor, AnyElement, App, ClipboardItem, Context, IntoElement, PromptButton, PromptLevel,
    WeakEntity, Window,
    assets::IconName,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants, DropdownButton},
        collapsible::Collapsible,
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
        progress::Progress,
        switch::Switch,
        theme::{ActiveTheme, Theme},
    },
    div,
    prelude::*,
    px,
};
use insights_i18n::{t, tf};
use insights_tools::{
    ToolKind,
    downloads::{Action, DownloadStatus, InstallProgress, Instance, Package, PathState, Scope},
};
use std::path::Path;

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::User => t!("ui.settings.current_user"),
        Scope::System => t!("ui.settings.all_users"),
    }
}

fn copy(workspace: &WeakEntity<Workspace>, text: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    let _ = workspace.update(cx, |ws, cx| {
        ws.status_message = Some(t!("ui.settings.copied").into());
        cx.notify();
    });
}

fn request(
    workspace: &WeakEntity<Workspace>,
    package: Package,
    action: ToolAction,
    window: &mut Window,
    cx: &mut App,
) {
    if let ToolAction::Manage(scope, Action::Uninstall) = action {
        let question = tf!(
            "ui.settings.confirm_remove",
            name = package.name,
            scope = scope_name(scope)
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            None,
            &[
                PromptButton::Ok(t!("ui.settings.uninstall").into()),
                PromptButton::Cancel(t!("ui.load.cancel").into()),
            ],
            cx,
        );
        let workspace = workspace.clone();
        cx.spawn(async move |cx| {
            if answer.await == Ok(0) {
                let _ = workspace.update(cx, |ws, cx| ws.manage_tool(package, action, cx));
            }
        })
        .detach();
    } else {
        let _ = workspace.update(cx, |ws, cx| ws.manage_tool(package, action, cx));
    }
}

fn suite_menu(
    mut menu: PopupMenu,
    workspace: &WeakEntity<Workspace>,
    status: &DownloadStatus,
    external_dir: Option<&Path>,
    latest: Option<&str>,
) -> PopupMenu {
    let package = status.package;
    let external = external_dir.is_some();
    let operation = |label: String, scope, action| {
        let ws = workspace.clone();
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            request(&ws, package, ToolAction::Manage(scope, action), window, cx);
        })
    };
    if package.downloadable() {
        if package.update_checkable() && !status.instances.is_empty() {
            let ws = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(t!("ui.settings.check_updates")).on_click(
                    move |_, window, cx| request(&ws, package, ToolAction::Check, window, cx),
                ),
            );
        }
        for scope in Scope::ALL {
            if let Some(instance) = status.instances.iter().find(|i| i.scope == scope) {
                let scope_label = scope_name(scope);
                let label = if !instance.healthy {
                    t!("ui.settings.repair")
                } else if instance.update_available(latest) {
                    t!("ui.settings.update")
                } else {
                    t!("ui.settings.reinstall")
                };
                menu = menu.item(operation(
                    format!("{label} · {scope_label}"),
                    scope,
                    Action::Install,
                ));
            } else if scope == Scope::System || external || !status.instances.is_empty() {
                let label = match scope {
                    Scope::User => t!("ui.settings.install_user"),
                    Scope::System => t!("ui.settings.install_all"),
                };
                menu = menu.item(operation(label.into(), scope, Action::Install));
            }
        }
        menu = menu.separator();
    }
    let open_folder = |label: String, path: &Path| {
        let path = path.to_owned();
        PopupMenuItem::new(label).on_click(move |_, _, cx| cx.open_with_system(&path))
    };
    let open_label = t!("ui.settings.open_folder");
    if let Some(path) = external_dir {
        menu = menu.item(open_folder(open_label.into(), path));
    }
    for instance in &status.instances {
        let label = if status.instances.len() > 1 {
            format!("{open_label} · {}", scope_name(instance.scope))
        } else {
            open_label.into()
        };
        menu = menu.item(open_folder(label, &instance.directory));
    }
    if let Some(command) = status.command {
        let ws = workspace.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("ui.settings.copy_command"))
                .on_click(move |_, _, cx| copy(&ws, command, cx)),
        );
    }
    menu = menu.link(t!("ui.settings.website"), package.url);
    let ws = workspace.clone();
    menu = menu.item(
        PopupMenuItem::new(t!("ui.settings.choose_existing")).on_click(move |_, _, cx| {
            let _ = ws.update(cx, |ws, cx| ws.choose_tool_path(package.kind, cx));
        }),
    );
    if !status.instances.is_empty() {
        menu = menu.separator();
        for instance in &status.instances {
            let label = format!(
                "{} · {}",
                t!("ui.settings.uninstall"),
                scope_name(instance.scope)
            );
            menu = menu.item(operation(label, instance.scope, Action::Uninstall).danger());
        }
    }
    menu
}

fn clipped() -> gpui_kit::Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

impl SettingsPage {
    pub(super) fn tools_header(
        &self,
        theme: &Theme,
        ws: &Workspace,
        compact: bool,
    ) -> impl IntoElement {
        let rescan = self.workspace.clone();
        let check = self.workspace.clone();
        let checking = ws
            .downloads
            .iter()
            .any(|r| matches!(r.running, Some((ToolAction::Check, _))));
        settings_section("settings-tools")
            .h(px(36.))
            .flex()
            .gap_1()
            .items_center()
            .child(div().flex_1().min_w_0().child(section_heading(
                theme,
                IconName::Wrench,
                t!("ui.settings.external_tools"),
            )))
            .child(
                style::button("settings-rescan-tools")
                    .track_focus(&self.tools_focus)
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .accessibility_label(t!("ui.settings.re_scan"))
                    .tooltip(t!("ui.settings.re_scan"))
                    .when(!compact, |b| b.label(t!("ui.settings.re_scan")))
                    .on_click(move |_, _, cx| {
                        let _ = rescan.update(cx, |ws, cx| ws.rescan_bridge_tools(cx));
                    }),
            )
            .child(
                style::button("settings-check-updates")
                    .secondary()
                    .disabled(checking)
                    .label(if checking {
                        t!("ui.settings.checking")
                    } else {
                        t!("ui.settings.check_updates")
                    })
                    .on_click(move |_, _, cx| {
                        let _ = check.update(cx, |ws, cx| ws.check_updates(cx));
                    }),
            )
    }

    pub(super) fn tool_row(
        &self,
        theme: &Theme,
        ws: &Workspace,
        index: usize,
        row: &ToolRow,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let status = &row.status;
        let p = status.package;
        let open = self.expanded == Some(p.kind);
        let executable = p
            .components
            .iter()
            .find_map(|kind| ws.bridge_tools.iter().find(|tool| tool.kind == *kind));
        let external_dir = executable
            .filter(|_| status.instances.is_empty())
            .and_then(|tool| tool.executable.parent());
        let primary = status
            .instances
            .iter()
            .find(|i| !i.healthy)
            .or_else(|| {
                status
                    .instances
                    .iter()
                    .find(|i| i.update_available(row.latest.as_deref()))
            })
            .or_else(|| status.instances.first());
        let invalid_path = p.components.iter().any(|&kind| {
            (row.saved_path(kind).is_some() || kind.environment_path().is_some())
                && !ws.bridge_tools.iter().any(|tool| tool.kind == kind)
        });
        let environment_configured = p
            .components
            .iter()
            .any(|kind| kind.environment_path().is_some());
        let saved_configured = p
            .components
            .iter()
            .any(|kind| row.saved_path(*kind).is_some());
        let (caption, color) = if let Some((action, _)) = &row.running {
            let label = match (action, row.progress) {
                (_, Some(InstallProgress::Downloading(percent))) => format!("{percent}%"),
                (_, Some(InstallProgress::Verifying)) => t!("ui.settings.verifying").into(),
                (_, Some(InstallProgress::Installing)) => t!("ui.settings.installing").into(),
                (ToolAction::Check, _) => t!("ui.settings.checking").into(),
                (ToolAction::Manage(_, Action::Install), _) => t!("ui.settings.preparing").into(),
                _ => String::new(),
            };
            (label, theme.muted_foreground)
        } else if invalid_path {
            (t!("ui.settings.invalid_path").into(), theme.warning)
        } else if environment_configured {
            (t!("ui.settings.environment").to_owned(), theme.success)
        } else if saved_configured {
            (t!("ui.settings.custom_path").to_owned(), theme.success)
        } else if let Some(instance) = primary {
            let scope = scope_name(instance.scope);
            let version = &instance.version;
            if !instance.healthy {
                (
                    format!("{} · {scope}", t!("ui.settings.incomplete")),
                    theme.warning,
                )
            } else if let Some(latest) = &row.latest
                && instance.update_available(Some(latest))
            {
                (
                    format!("{version} → {latest} · {scope}"),
                    ChromeStyle::new(theme).accent,
                )
            } else if open {
                (String::new(), theme.success)
            } else {
                (format!("{version} · {scope}"), theme.success)
            }
        } else if external_dir.is_some() {
            (t!("ui.settings.detected").to_owned(), theme.success)
        } else {
            (
                row.latest.clone().unwrap_or_default(),
                theme.muted_foreground,
            )
        };
        let toggle = move |page: &mut Self,
                           _: &gpui_kit::ClickEvent,
                           _: &mut Window,
                           cx: &mut Context<Self>| {
            page.expanded = (!open).then_some(p.kind);
            cx.notify();
        };
        let trigger = div()
            .id(("tool-row", index))
            .w_full()
            .flex()
            .h(px(38.))
            .items_center()
            .gap_1()
            .hover(|s| s.bg(theme.list_hover))
            .child(
                style::button(("tool-expand", index))
                    .ghost()
                    .px_1()
                    .track_focus(&self.suite_focus[index])
                    .aria_expanded(open)
                    .accessibility_label(tf!("ui.settings.details", name = p.name))
                    .icon(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .on_click(cx.listener(toggle)),
            )
            .child(
                clipped()
                    .flex_1()
                    .id(("tool-name", index))
                    .cursor_pointer()
                    .child(p.name)
                    .on_click(cx.listener(toggle)),
            )
            .child(
                clipped()
                    .max_w(px(208.))
                    .text_size(DETAIL)
                    .text_color(color)
                    .mr_1()
                    .child(caption),
            )
            .child(self.actions(index, row, primary, external_dir));
        settings_section(p.folder)
            .border_b_1()
            .border_color(theme.table_row_border)
            .child(
                Collapsible::new()
                    .w_full()
                    .open(open)
                    .child(trigger)
                    .when(open, |c| c.content(self.details(theme, ws, row))),
            )
            .when_some(row.error.as_ref(), |el, (action, message)| {
                let action = *action;
                let ws = self.workspace.clone();
                let hint = message.clone();
                let error = div()
                    .pl_6()
                    .pb_1()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(
                        clipped()
                            .flex_1()
                            .id(("tool-error", index))
                            .text_size(DETAIL)
                            .text_color(theme.danger)
                            .child(message.clone())
                            .tooltip(move |window, cx| {
                                style::tooltip(hint.clone(), cx.theme())
                                    .max_w(px(450.))
                                    .build(window, cx)
                            }),
                    )
                    .child(
                        style::button(("tool-retry", index))
                            .ghost()
                            .label(t!("ui.settings.retry"))
                            .on_click(move |_, window, cx| request(&ws, p, action, window, cx)),
                    );
                #[cfg(unix)]
                let error = error.when_some(
                    match action {
                        ToolAction::Manage(Scope::System, op) => p.admin_command(op),
                        _ => None,
                    },
                    |error, command| {
                        let ws = self.workspace.clone();
                        error.child(
                            style::button(("tool-admin-command", index))
                                .secondary()
                                .label(t!("ui.settings.copy_admin"))
                                .tooltip(command.clone())
                                .on_click(move |_, _, cx| copy(&ws, &command, cx)),
                        )
                    },
                );
                el.child(error)
            })
    }

    fn actions(
        &self,
        index: usize,
        row: &ToolRow,
        primary: Option<&Instance>,
        external_dir: Option<&Path>,
    ) -> AnyElement {
        if let Some((action, cancel)) = &row.running {
            let cancel = cancel.clone();
            return div()
                .flex()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .child(
                    Progress::new(("tool-progress", index))
                        .w(px(72.))
                        .map(|bar| match row.progress {
                            Some(InstallProgress::Downloading(percent)) => {
                                bar.value(percent.into())
                            }
                            _ => bar.loading(true),
                        })
                        .accessibility_label(row.status.package.name),
                )
                .when(
                    matches!(
                        action,
                        ToolAction::Check | ToolAction::Manage(_, Action::Install)
                    ),
                    |el| {
                        el.child(
                            style::button(("tool-cancel", index))
                                .ghost()
                                .label(t!("ui.load.cancel"))
                                .on_click(move |_, _, _| cancel.cancel()),
                        )
                    },
                )
                .into_any_element();
        }
        let status = row.status.clone();
        let p = status.package;
        let latest = row.latest.clone();
        let menu_ws = self.workspace.clone();
        let external = external_dir.is_some();
        let external_dir = external_dir.map(Path::to_owned);
        let menu = move |menu, _: &mut Window, _: &mut Context<PopupMenu>| {
            suite_menu(
                menu,
                &menu_ws,
                &status,
                external_dir.as_deref(),
                latest.as_deref(),
            )
        };
        let more = tf!("ui.settings.more", name = p.name);
        let (label, scope) = match primary {
            Some(i) if !i.healthy => (t!("ui.settings.repair"), i.scope),
            Some(i) if i.update_available(row.latest.as_deref()) => {
                (t!("ui.settings.update"), i.scope)
            }
            _ if external || primary.is_some() || !p.downloadable() => {
                return Button::new(("tool-more", index))
                    .small()
                    .secondary()
                    .label(if external || primary.is_some() {
                        t!("ui.settings.manage")
                    } else {
                        t!("ui.settings.get")
                    })
                    .dropdown_caret(true)
                    .accessibility_label(more)
                    .dropdown_menu_with_anchor(Anchor::TopRight, menu)
                    .into_any_element();
            }
            _ => (t!("ui.settings.install"), Scope::User),
        };
        let ws = self.workspace.clone();
        let button = Button::new(("tool-primary", index))
            .secondary()
            .label(label)
            .accessibility_label(format!("{label} {}", p.name))
            .tooltip(scope_name(scope))
            .on_click(move |_, window, cx| {
                request(
                    &ws,
                    p,
                    ToolAction::Manage(scope, Action::Install),
                    window,
                    cx,
                );
            });
        DropdownButton::new(("tool-options", index))
            .small()
            .flex_shrink_0()
            .button(button)
            .menu_accessibility_label(more)
            .dropdown_menu_with_anchor(Anchor::TopRight, menu)
            .into_any_element()
    }

    fn details(&self, theme: &Theme, ws: &Workspace, row: &ToolRow) -> impl IntoElement {
        let p = row.status.package;
        div()
            .w_full()
            .pl_6()
            .pb_2()
            .flex()
            .flex_col()
            .children(row.status.instances.iter().map(|instance| {
                let active = p.components.iter().any(|kind| {
                    ws.bridge_tools.iter().any(|tool| {
                        tool.kind == *kind && tool.executable.starts_with(&instance.directory)
                    })
                });
                let ws = self.workspace.clone();
                let scope = instance.scope;
                let label = match instance.path {
                    PathState::Partial => t!("ui.settings.path_partial"),
                    PathState::Preexisting => t!("ui.settings.path_existing"),
                    PathState::Unavailable => t!("ui.settings.path_unavailable"),
                    _ => t!("ui.settings.terminal"),
                };
                let directory = instance.directory.display().to_string();
                let mut caption = format!("{} · {}", scope_name(scope), instance.version);
                if active && row.status.instances.len() > 1 {
                    caption.push_str(&format!(" · {}", t!("ui.settings.active_install")));
                }
                div()
                    .h(ROW)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        clipped()
                            .flex_1()
                            .id(format!("{}-{scope:?}-dir", p.folder))
                            .text_color(theme.muted_foreground)
                            .child(caption)
                            .tooltip(move |window, cx| {
                                style::tooltip(directory.clone(), cx.theme()).build(window, cx)
                            }),
                    )
                    .child(
                        Switch::new(format!("{}-{scope:?}-terminal", p.folder))
                            .xsmall()
                            .checked(matches!(
                                instance.path,
                                PathState::On | PathState::Partial | PathState::Preexisting
                            ))
                            .disabled(
                                row.running.is_some()
                                    || !(instance.path == PathState::On
                                        || instance.path == PathState::Partial
                                        || (instance.path == PathState::Off && instance.healthy)),
                            )
                            .label(label)
                            .accessibility_label(format!(
                                "{} · {} · {label}",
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
            }))
            .children(
                p.components
                    .iter()
                    .map(|&kind| self.component(theme, ws, kind, row.saved_path(kind))),
            )
    }

    fn component(
        &self,
        theme: &Theme,
        ws: &Workspace,
        kind: ToolKind,
        saved: Option<&Path>,
    ) -> impl IntoElement {
        let name = kind.display_name();
        let key = kind.environment_variable();
        let tool = ws.bridge_tools.iter().find(|tool| tool.kind == kind);
        let environment = kind.environment_path();
        let configured = environment.as_deref().or(saved);
        let invalid = tool.is_none() && configured.is_some();
        let path = tool
            .map(|tool| tool.executable.as_path())
            .or(configured)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| key.to_owned());
        let hint = if invalid {
            let precedence = environment
                .as_ref()
                .map(|_| format!("\n{}", t!("ui.settings.environment_precedence")))
                .unwrap_or_default();
            format!(
                "{} · {key}\n{path}{precedence}",
                t!("ui.settings.invalid_path")
            )
        } else if tool.is_some() {
            format!("{path}\n{key}")
        } else {
            tf!(
                "ui.settings.set_choose_an_executable_or_add_it",
                env_var = key
            )
        };
        let copy_path = self.workspace.clone();
        let choose = self.workspace.clone();
        let reset = self.workspace.clone();
        div()
            .id(key)
            .h(ROW)
            .flex()
            .items_center()
            .gap_1()
            .child(clipped().w(px(155.)).child(name))
            .child(
                clipped()
                    .flex_1()
                    .id("tool-path")
                    .text_size(DETAIL)
                    .font_family(theme.mono_font_family.clone())
                    .text_color(if invalid {
                        theme.warning
                    } else {
                        theme.muted_foreground
                    })
                    .text_ellipsis_middle()
                    .child(path.clone())
                    .tooltip(move |window, cx| {
                        style::tooltip(hint.clone(), cx.theme())
                            .max_w(px(480.))
                            .build(window, cx)
                    }),
            )
            .when(tool.is_some() || configured.is_some(), |el| {
                el.child(
                    style::button(format!("copy-{key}"))
                        .ghost()
                        .w(style::CONTROL)
                        .px_0()
                        .icon(IconName::Copy)
                        .tooltip(t!("ui.settings.copy_path"))
                        .accessibility_label(format!("{} · {name}", t!("ui.settings.copy_path")))
                        .on_click(move |_, _, cx| copy(&copy_path, &path, cx)),
                )
            })
            .child(
                style::button(format!("choose-{key}"))
                    .ghost()
                    .text_color(ChromeStyle::new(theme).accent)
                    .label(t!("ui.settings.choose"))
                    .accessibility_label(tf!("ui.settings.choose_executable", v = name))
                    .on_click(move |_, _, cx| {
                        let _ = choose.update(cx, |ws, cx| ws.choose_tool_path(kind, cx));
                    }),
            )
            .when(saved.is_some(), |el| {
                el.child(
                    style::button(format!("reset-{key}"))
                        .ghost()
                        .label(t!("ui.settings.reset"))
                        .accessibility_label(tf!("ui.settings.reset_executable", v = name))
                        .on_click(move |_, _, cx| {
                            let _ = reset.update(cx, |ws, cx| ws.set_tool_path(kind, None, cx));
                        }),
                )
            })
    }
}
