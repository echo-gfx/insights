//! Inline installation scope. Existing versions always keep their scope.
use super::{Primary, SettingsPage, Suite, ToolAction, request, scope_name};
use crate::style;
use gpui_kit::{
    Context, IntoElement, KeyDownEvent, Role, Window,
    assets::IconName,
    component::{
        ActiveTheme, Disableable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
    px,
};
use insights_i18n::t;
use insights_tools::downloads::{Action, Scope};

impl SettingsPage {
    pub(in crate::views::settings) fn dismiss_install(
        &mut self,
        _: &crate::actions::EscapeDismiss,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((index, _)) = self.installing.take() {
            self.suite_focus[index].focus(window, cx);
            cx.notify();
        }
    }

    fn set_scope(
        &mut self,
        index: usize,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.installing = Some((index, scope));
        self.scope_focus[scope as usize].focus(window, cx);
        cx.notify();
    }

    pub(super) fn install_button(&self, suite: &Suite<'_>, cx: &Context<Self>) -> Button {
        let row = suite.row;
        let index = suite.index;
        let name = row.status.package.name;
        let first = row.status.instances.first();
        let scope = if first.is_some_and(|i| i.scope == Scope::User) {
            Scope::System
        } else {
            Scope::User
        };
        let label = match (first, scope) {
            (None, _) => t!("ui.settings.install_options"),
            (_, Scope::User) => t!("ui.settings.install_user"),
            (_, Scope::System) => t!("ui.settings.install_all"),
        };
        let id = if suite.primary() == Some(Primary::Install) {
            "tool-primary"
        } else {
            "tool-add"
        };
        style::button((id, index))
            .accessibility_label(format!("{label} · {name}"))
            .label(label)
            .on_click(cx.listener(move |page, _, window, cx| {
                page.set_scope(index, scope, window, cx);
            }))
    }

    pub(super) fn scope_picker(
        &self,
        suite: &Suite<'_>,
        selected: Scope,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let index = suite.index;
        let p = suite.row.status.package;
        let both = suite.row.status.instances.is_empty();
        let theme = cx.theme();
        let scope_label = t!("ui.settings.scope");
        let admin = t!("ui.settings.admin_required");
        let choices = div()
            .id(("scope", index))
            .role(Role::RadioGroup)
            .aria_label(format!("{} · {scope_label}", p.name))
            .flex()
            .items_center()
            .p(px(2.))
            .rounded(style::BUTTON_RADIUS)
            .bg(theme.foreground.opacity(0.055))
            .on_key_down(cx.listener(move |page, event: &KeyDownEvent, window, cx| {
                if !both || event.keystroke.modifiers.modified() {
                    return;
                }
                let scope = match event.keystroke.key.as_str() {
                    "home" => Scope::User,
                    "end" => Scope::System,
                    "left" | "right" | "up" | "down" if selected == Scope::User => Scope::System,
                    "left" | "right" | "up" | "down" => Scope::User,
                    _ => return,
                };
                cx.stop_propagation();
                page.set_scope(index, scope, window, cx);
            }))
            .children(Scope::ALL.map(|scope| {
                let active = scope == selected;
                let label = scope_name(scope);
                let id = match scope {
                    Scope::User => "scope-user",
                    Scope::System => "scope-system",
                };
                style::button((id, index))
                    .ghost()
                    .role(Role::RadioButton)
                    .track_focus(&self.scope_focus[scope as usize])
                    .tab_stop(active)
                    .disabled(!both && !active)
                    .toggled(active)
                    .label(label)
                    .px_1p5()
                    .when(scope == Scope::System, |b| {
                        b.icon(IconName::Shield)
                            .tooltip(admin)
                            .accessibility_label(format!("{label} · {admin}"))
                    })
                    .when(active, |b| {
                        b.bg(theme.primary.opacity(0.14)).text_color(theme.primary)
                    })
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.set_scope(index, scope, window, cx)
                    }))
            }));
        div()
            .flex()
            .flex_shrink_0()
            .gap_1()
            .items_center()
            .when(!suite.narrow, |el| {
                el.child(
                    div()
                        .mr_1()
                        .text_color(theme.muted_foreground)
                        .child(scope_label),
                )
            })
            .child(choices)
            .when(!suite.narrow, |el| {
                el.child(
                    div()
                        .w(px(150.))
                        .pl_1()
                        .text_size(style::DETAIL)
                        .text_color(theme.warning)
                        .when(selected == Scope::System, |el| el.child(admin)),
                )
            })
            .child(
                style::button(("scope-cancel", index))
                    .ghost()
                    .label(t!("ui.load.cancel"))
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.installing = None;
                        page.suite_focus[index].focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                style::button(("scope-install", index))
                    .primary()
                    .accessibility_label(format!(
                        "{} {} · {}",
                        t!("ui.settings.install"),
                        p.name,
                        scope_name(selected)
                    ))
                    .label(t!("ui.settings.install"))
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.installing = None;
                        page.suite_focus[index].focus(window, cx);
                        request(
                            &page.workspace,
                            p,
                            ToolAction::Manage(selected, Action::Install),
                            window,
                            cx,
                        );
                        cx.notify();
                    })),
            )
    }
}
