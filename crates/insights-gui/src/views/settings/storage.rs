use super::{SettingsPage, tools::copy};
use crate::{session::format_file_size, style, workspace::Workspace};
use gpui_kit::{
    Anchor, App, IntoElement, TestSupportExt, WeakEntity, Window,
    assets::IconName,
    component::{
        Disableable, WindowExt,
        button::ButtonVariants,
        menu::{DropdownMenu, PopupMenuItem},
        theme::{ActiveTheme, Theme},
    },
    div,
    prelude::*,
    px,
};
use insights_i18n::{t, tf};
use insights_tools::storage::{Existing, Location};
use std::path::{Path, PathBuf};

fn caption(path: &Path) -> String {
    if let Some(home) = std::env::home_dir()
        && let Ok(relative) = path.strip_prefix(home)
    {
        return Path::new("~").join(relative).display().to_string();
    }
    path.display().to_string()
}

impl SettingsPage {
    pub(crate) fn confirm_directory(
        workspace: WeakEntity<Workspace>,
        location: Location,
        selected: Option<PathBuf>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let question = match location {
            Location::DecodeCache => t!("ui.settings.move_cache"),
            Location::UserTools => t!("ui.settings.move_tools"),
        };
        let Some(target) = selected.clone().or_else(|| location.default_dir()) else {
            return;
        };
        window.open_dialog(cx, move |dialog, _, cx| {
            let button = |id: &'static str, label: &'static str, choice| {
                let workspace = workspace.clone();
                let selected = selected.clone();
                style::button(id)
                    .h(px(28.))
                    .px_3()
                    .label(label)
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        if let Some(mode) = choice {
                            let _ = workspace.update(cx, |ws, cx| {
                                ws.change_directory(location, selected.clone(), mode, window, cx);
                            });
                        }
                    })
            };
            let theme = cx.theme();
            dialog
                .centered()
                .width(px(480.))
                .close_button(false)
                .title(question)
                .child(
                    div()
                        .w_full()
                        .text_size(style::TEXT)
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .child(target.display().to_string()),
                )
                .footer(
                    div()
                        .flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(button("storage-cancel", t!("ui.load.cancel"), None).ghost())
                        .child(div().flex_1())
                        .child(
                            button(
                                "storage-keep",
                                t!("ui.settings.keep_data"),
                                Some(Existing::Keep),
                            )
                            .secondary(),
                        )
                        .child(
                            button(
                                "storage-move",
                                t!("ui.settings.move_data"),
                                Some(Existing::Move),
                            )
                            .primary(),
                        ),
                )
        });
    }

    pub(super) fn storage_row(
        &self,
        theme: &Theme,
        ws: &Workspace,
        location: Location,
    ) -> impl IntoElement {
        let (id, label, choose) = match location {
            Location::DecodeCache => (
                "cache",
                t!("ui.settings.decode_cache"),
                t!("ui.settings.choose_cache"),
            ),
            Location::UserTools => (
                "tools",
                t!("ui.settings.tool_location"),
                t!("ui.settings.choose_tools"),
            ),
        };
        let path = ws.storage.path(location);
        let full = path.map(|p| p.display().to_string()).unwrap_or_default();
        let busy = !ws.storage_available(location);
        let changing = ws.storage.changing == Some(location);
        let can_reset = ws.storage.can_reset(location) && !busy;
        let can_clear = ws.storage.cache.files > 0 && !busy;
        let open = self.workspace.clone();
        let browse = self.workspace.clone();
        let menu_ws = self.workspace.clone();
        let more = tf!("ui.settings.location_options", name = label);
        let folder = path.map(Path::to_owned);
        let tooltip = full.clone();
        let path_button = style::button(format!("storage-{id}-path"))
            .ghost()
            .min_w_0()
            .flex_1()
            .px_1p5()
            .disabled(path.is_none())
            .accessibility_label(format!("{} · {full}", t!("ui.settings.open_directory")))
            .child(
                div()
                    .id(format!("storage-{id}-label"))
                    .tooltip(move |window, cx| {
                        style::tooltip(tooltip.clone(), cx.theme())
                            .max_w(px(480.))
                            .build(window, cx)
                    })
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .text_size(style::TEXT)
                    .font_family(theme.mono_font_family.clone())
                    .child(path.map(caption).unwrap_or_else(|| "—".into())),
            )
            .on_click(move |_, _, cx| {
                let Some(path) = folder.clone() else { return };
                let workspace = open.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { std::fs::create_dir_all(&path).map(|()| path) });
                cx.spawn(async move |cx| match task.await {
                    Ok(path) => cx.update(|cx| cx.open_with_system(&path)),
                    Err(err) => {
                        let _ = workspace.update(cx, |ws, cx| {
                            ws.status_message = Some(tf!("ui.settings.open_failed", err = err));
                            cx.notify();
                        });
                    }
                })
                .detach();
            });
        let picker = style::button(format!("storage-{id}-choose"))
            .ghost()
            .size(style::TITLE_BUTTON)
            .p_0()
            .icon(IconName::FolderOpen)
            .loading(changing)
            .disabled(busy)
            .tooltip(choose)
            .accessibility_label(choose)
            .on_click(move |_, window, cx| {
                let _ = browse.update(cx, |ws, cx| ws.choose_directory(location, window, cx));
            });
        let options = style::button(format!("storage-{id}-more"))
            .ghost()
            .size(style::TITLE_BUTTON)
            .p_0()
            .icon(IconName::Ellipsis)
            .tooltip(more.clone())
            .accessibility_label(more)
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                let (copy_ws, reset, clear) = (menu_ws.clone(), menu_ws.clone(), menu_ws.clone());
                let full = full.clone();
                let menu = menu
                    .min_w(px(174.))
                    .item(
                        PopupMenuItem::new(t!("ui.settings.copy_path"))
                            .icon(IconName::Copy)
                            .disabled(full.is_empty())
                            .on_click(move |_, _, cx| copy(&copy_ws, &full, cx)),
                    )
                    .item(
                        PopupMenuItem::new(t!("ui.settings.reset_location"))
                            .icon(IconName::RotateCcw)
                            .disabled(!can_reset)
                            .on_click(move |_, window, cx| {
                                let _ = reset.update(cx, |ws, cx| {
                                    ws.change_directory(location, None, Existing::Ask, window, cx)
                                });
                            }),
                    );
                if location == Location::DecodeCache {
                    menu.separator().item(
                        PopupMenuItem::new(t!("ui.settings.clear_cache"))
                            .icon(IconName::Trash)
                            .disabled(!can_clear)
                            .on_click(move |_, _, cx| {
                                let _ = clear.update(cx, |ws, cx| ws.clear_decode_cache(cx));
                            }),
                    )
                } else {
                    menu
                }
            });
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .child(path_button)
            .when(location == Location::DecodeCache, |el| {
                el.child(
                    div()
                        .id("storage-cache-size")
                        .test_support()
                        .flex_shrink_0()
                        .mx_1()
                        .font_family(theme.mono_font_family.clone())
                        .whitespace_nowrap()
                        .text_color(theme.muted_foreground)
                        .child(format_file_size(ws.storage.cache.bytes)),
                )
            })
            .child(picker)
            .child(options)
    }
}
