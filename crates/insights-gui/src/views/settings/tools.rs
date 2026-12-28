//! Expandable tool suites. Only installations with an Insights receipt have
//! management controls. Discovered executables can always be inspected.
mod details;
mod scope;

use super::{SettingsPage, settings_section};
use crate::{
    style::{self, DETAIL},
    workspace::{PathSource, ToolAction, ToolRow, Workspace},
};
use gpui_kit::TestSupportExt;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, Entity, FontWeight, Hsla, IntoElement, Pixels,
    PromptButton, PromptLevel, WeakEntity, Window,
    assets::IconName,
    component::{
        Disableable, Icon, Sizable,
        button::{ButtonCustomVariant, ButtonVariants},
        progress::Progress,
        spinner::Spinner,
        theme::{ActiveTheme, Theme},
    },
    div,
    prelude::*,
    px,
};
use insights_i18n::{t, tf};
use insights_tools::{
    ToolKind,
    downloads::{Action, InstallProgress, Instance, Package, Scope},
};

const ACTION_WIDTH: Pixels = px(82.);
const DETAIL_INSET: Pixels = px(26.);

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::User => t!("ui.settings.current_user"),
        Scope::System => t!("ui.settings.all_users"),
    }
}

pub(super) fn copy(workspace: &WeakEntity<Workspace>, text: &str, cx: &mut App) {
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
    let replacing = |scope| {
        let Some(ws) = workspace.upgrade() else {
            return false;
        };
        let row = ws
            .read(cx)
            .downloads
            .iter()
            .find(|r| r.status.package == package);
        row.is_some_and(|r| {
            r.status
                .instances
                .iter()
                .any(|i| i.scope == scope && maintenance(i, r.latest.as_deref()).is_none())
        })
    };
    let confirm = match action {
        ToolAction::Manage(scope, Action::Uninstall) => Some((
            tf!(
                "ui.settings.confirm_remove",
                name = package.name,
                scope = scope_name(scope)
            ),
            t!("ui.settings.uninstall"),
        )),
        ToolAction::Manage(scope, Action::Install) if replacing(scope) => Some((
            tf!(
                "ui.settings.confirm_reinstall",
                name = package.name,
                scope = scope_name(scope)
            ),
            t!("ui.settings.reinstall_action"),
        )),
        _ => None,
    };
    if let Some((question, label)) = confirm {
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            None,
            &[
                PromptButton::Ok(label.into()),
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

fn clipped() -> gpui_kit::Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

fn maintenance(instance: &Instance, latest: Option<&str>) -> Option<&'static str> {
    if !instance.healthy {
        Some(t!("ui.settings.repair"))
    } else if instance.update_available(latest) {
        Some(t!("ui.settings.update"))
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Primary {
    Install,
    Get,
    Maintain(Scope, &'static str),
    Expand(&'static str),
}

struct Suite<'a> {
    index: usize,
    row: &'a ToolRow,
    narrow: bool,
}

impl Suite<'_> {
    fn primary(&self) -> Option<Primary> {
        let p = self.row.status.package;
        if let Some(bad) = self.row.components.iter().find(|c| c.invalid) {
            return Some(Primary::Expand(if bad.source == PathSource::Environment {
                t!("ui.settings.show_error")
            } else {
                t!("ui.settings.fix_path")
            }));
        }
        let latest = self.row.latest.as_deref();
        match self.row.status.instances.as_slice() {
            [] if self
                .row
                .components
                .iter()
                .all(|c| c.path.is_some() || c.kind == ToolKind::RenderDocPython) =>
            {
                None
            }
            [] if p.downloadable() => Some(Primary::Install),
            [] => Some(Primary::Get),
            [one] => maintenance(one, latest).map(|label| Primary::Maintain(one.scope, label)),
            many => many
                .iter()
                .any(|i| maintenance(i, latest).is_some())
                .then(|| Primary::Expand(t!("ui.settings.select_version"))),
        }
    }

    fn caption(&self, theme: &Theme) -> (String, Hsla) {
        let row = self.row;
        let muted = theme.muted_foreground;
        if let Some(activity) = row.activity() {
            return (activity, muted);
        }
        if self.row.components.iter().any(|c| c.invalid) {
            return (t!("ui.settings.invalid_path").into(), theme.warning);
        }
        let instances = &row.status.instances;
        if let Some(instance) = instances.iter().find(|i| !i.healthy) {
            return (
                format!(
                    "{} · {}",
                    scope_name(instance.scope),
                    t!("ui.settings.incomplete")
                ),
                theme.warning,
            );
        }
        if let Some(latest) = &row.latest {
            let mut outdated = instances
                .iter()
                .filter(|i| i.update_available(Some(latest)));
            if let Some(first) = outdated.next() {
                let text = if outdated.next().is_some() {
                    t!("ui.settings.update_both").to_owned()
                } else if instances.len() > 1 {
                    format!("{} · {} → {latest}", scope_name(first.scope), first.version)
                } else {
                    format!("{} → {latest}", first.version)
                };
                return (text, theme.primary);
            }
        }
        let versions = match instances.as_slice() {
            [a, b] if a.version != b.version => format!("{} / {}", a.version, b.version),
            [first, ..] => first.version.clone(),
            [] => String::new(),
        };
        (versions, muted)
    }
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
        let checking = ws.update_checks.is_some();
        let editing = self.installing.map(|(index, _)| index);
        let checkable = ws.update_candidates(editing).next().is_some();
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .justify_end()
            .gap_1p5()
            .items_center()
            .when_some(ws.update_checks.as_ref(), |el, checks| {
                el.child(
                    div()
                        .id("tool-check-count")
                        .test_support()
                        .role(gpui_kit::Role::Status)
                        .flex()
                        .gap_1p5()
                        .items_center()
                        .text_color(theme.muted_foreground)
                        .when(checks.show_spinner, |el| {
                            el.child(
                                div()
                                    .id("tool-check-spinner")
                                    .test_support()
                                    .child(Spinner::new().with_size(px(14.)).color(theme.primary)),
                            )
                        })
                        .when(!compact, |el| el.child(t!("ui.settings.checking")))
                        .child(format!("{} / {}", checks.done, checks.total)),
                )
            })
            .child(
                style::button("settings-rescan-tools")
                    .track_focus(&self.tools_focus)
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .accessibility_label(t!("ui.settings.re_scan"))
                    .tooltip(t!("ui.settings.re_scan"))
                    .when(compact, |b| b.size(style::CONTROL).p_0())
                    .when(!compact, |b| b.label(t!("ui.settings.re_scan")))
                    .on_click(move |_, _, cx| {
                        let _ = rescan.update(cx, |ws, cx| ws.rescan_bridge_tools(cx));
                    }),
            )
            .child(
                style::button("settings-check-updates")
                    .secondary()
                    .min_w(ACTION_WIDTH)
                    .disabled(!checking && !checkable)
                    .label(if checking {
                        t!("ui.settings.cancel_checks")
                    } else {
                        t!("ui.settings.check_updates")
                    })
                    .on_click(move |_, _, cx| {
                        let _ = check.update(cx, |ws, cx| ws.check_updates(editing, cx));
                    }),
            )
    }

    fn expand(
        &mut self,
        index: usize,
        kind: ToolKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.suite_focus[index].focus(window, cx);
        self.expanded = (self.expanded != Some(kind)).then_some(kind);
        self.revealing_suite = self.expanded.is_some();
        cx.notify();
    }

    pub(super) fn tool_row(
        &mut self,
        workspace: &Entity<Workspace>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = workspace.read(cx).downloads[index].status.package;
        let open = self.expanded == Some(p.kind);
        let reveal = style::control_progress((p.folder, "details"), open, window, cx);
        let hover = style::control_progress(
            (p.folder, "hover"),
            self.hovered_suite == Some(index),
            window,
            cx,
        );
        // Follow a deliberate expansion only. A scan, download or later focus
        // change must not pull the reader back to this suite.
        if open && self.revealing_suite {
            let focused = self.suite_focus[index].is_focused(window);
            if focused {
                self.scroll_handle().scroll_to_item(index);
            }
            self.revealing_suite = focused && reveal < 1.;
        }
        let theme = cx.theme();
        let row = &workspace.read(cx).downloads[index];
        let narrow = window.viewport_size().width < px(900.);
        let suite = Suite { index, row, narrow };
        let editing = self.installing.filter(|&(i, _)| i == index);
        if let Some((_, scope)) = editing
            && (row.running.is_some() || row.status.instances.iter().any(|i| i.scope == scope))
        {
            // A rescan may have found an installation completed outside the app.
            self.installing = None;
        }
        let scope = self
            .installing
            .and_then(|(i, scope)| (i == index).then_some(scope));
        let (caption, color) = suite.caption(theme);
        let ink = theme.muted_foreground.blend(theme.primary.opacity(reveal));
        let highlight = theme.foreground.opacity(0.055 * hover);
        let mut description = tf!("ui.settings.details", name = p.name);
        if !caption.is_empty() {
            description.push_str(" · ");
            description.push_str(&caption);
        }
        let trigger = style::button(("tool-expand", index))
            .custom(
                ButtonCustomVariant::new(cx)
                    .hover(highlight)
                    .active(theme.foreground.opacity(0.09)),
            )
            .bg(highlight)
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .p_0()
            .cursor_pointer()
            .track_focus(&self.suite_focus[index])
            .aria_expanded(open)
            .accessibility_label(description)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .child(style::disclosure_icon(reveal, ink))
                    .child(
                        clipped()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .when(!narrow && scope.is_none(), |el| {
                                el.w(px(246.)).flex_shrink_0()
                            })
                            .child(p.name),
                    )
                    .when(scope.is_none() && !caption.is_empty(), |el| {
                        el.child(
                            clipped()
                                .text_size(style::TEXT)
                                .text_color(color)
                                .child(caption),
                        )
                    }),
            )
            .on_hover(cx.listener(move |page, hovered: &bool, _, cx| {
                if *hovered {
                    page.hovered_suite = Some(index);
                } else if page.hovered_suite == Some(index) {
                    page.hovered_suite = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |page, _, window, cx| {
                page.expand(index, p.kind, window, cx);
            }));
        settings_section(p.folder)
            .border_b_1()
            .border_color(theme.table_row_border)
            .child(
                div()
                    .id(("tool-row", index))
                    .w_full()
                    .h(px(38.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(trigger)
                    .when_some(scope, |el, scope| {
                        el.child(self.scope_picker(&suite, scope, cx))
                    })
                    .when(scope.is_none(), |el| {
                        el.children(self.actions(&suite, open, cx))
                    }),
            )
            .when(reveal > 0., |section| {
                let (body, height) = self.details(&suite, cx);
                section.child(
                    div()
                        .w_full()
                        .h(height * reveal)
                        .overflow_hidden()
                        .opacity(reveal)
                        .child(body),
                )
            })
            .when_some(row.error.as_ref(), |el, (action, message)| {
                let action = *action;
                let ws = self.workspace.clone();
                let hint = message.clone();
                let error = div()
                    .pl(DETAIL_INSET)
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

    fn actions(&self, suite: &Suite<'_>, open: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let index = suite.index;
        let row = suite.row;
        let p = row.status.package;
        if let Some((action, cancel)) = &row.running {
            let cancel = cancel.clone();
            let percent = match row.progress {
                Some(InstallProgress::Downloading(percent)) => Some(percent),
                _ => None,
            };
            let cancel_label = format!("{} · {}", t!("ui.load.cancel"), p.name);
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .when_some(percent, |el, percent| {
                        el.child(
                            Progress::new(("tool-progress", index))
                                .w(px(if suite.narrow { 72. } else { 110. }))
                                .value(percent.into())
                                .accessibility_label(p.name),
                        )
                    })
                    .when(
                        matches!(
                            action,
                            ToolAction::Check | ToolAction::Manage(_, Action::Install)
                        ),
                        |el| {
                            el.child(
                                style::button(("tool-cancel", index))
                                    .ghost()
                                    .accessibility_label(cancel_label.clone())
                                    .when(*action == ToolAction::Check, |b| {
                                        b.p_0()
                                            .w(style::CONTROL)
                                            .icon(IconName::X)
                                            .tooltip(cancel_label)
                                    })
                                    .when(*action != ToolAction::Check, |b| {
                                        b.label(t!("ui.load.cancel"))
                                    })
                                    .on_click(move |_, _, _| cancel.cancel()),
                            )
                        },
                    )
                    .into_any_element(),
            );
        }
        let ws = self.workspace.clone();
        let id = ("tool-primary", index);
        let base = style::button(id).min_w(ACTION_WIDTH).h(px(26.));
        let button = match suite.primary()? {
            Primary::Install => self
                .install_button(suite, cx)
                .secondary()
                .min_w(ACTION_WIDTH)
                .h(px(26.)),
            Primary::Get => base
                .ghost()
                .accessibility_label(format!("{} · {}", t!("ui.settings.get"), p.name))
                .tooltip(p.url)
                .child(t!("ui.settings.get"))
                .child(Icon::new(IconName::ExternalLink).size_3())
                .on_click(move |_, _, cx| cx.open_url(p.url)),
            Primary::Maintain(scope, label) => base
                .secondary()
                .accessibility_label(format!("{label} {} · {}", p.name, scope_name(scope)))
                .tooltip(scope_name(scope))
                .label(label)
                .on_click(move |_, window, cx| {
                    request(
                        &ws,
                        p,
                        ToolAction::Manage(scope, Action::Install),
                        window,
                        cx,
                    );
                }),
            Primary::Expand(_) if open => return None,
            Primary::Expand(label) => base
                .ghost()
                .label(label)
                .accessibility_label(format!("{label} · {}", p.name))
                .on_click(cx.listener(move |page, _, window, cx| {
                    page.expand(index, p.kind, window, cx);
                })),
        };
        Some(button.into_any_element())
    }
}
