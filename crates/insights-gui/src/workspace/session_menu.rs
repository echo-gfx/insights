//! The session picker is also the file menu. Build the expensive details only
//! on open, so file names are the only capture data needed for the title bar.
use insights_i18n::{t, tf, tr};
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon,
    button::{ButtonCustomVariant, ButtonVariants},
    menu::{PopupMenu, PopupMenuItem},
    popover::Popover,
    theme::ActiveTheme,
};
use gpui_kit::{
    Context, DismissEvent, Focusable, FontWeight, IntoElement, TextOverflow, WeakEntity, Window,
    div, prelude::*, px,
};
use insights_model::SourceFormat;

use super::{AppPage, SessionSlot, Workspace, toolbar::ToolbarLayout};
use crate::actions::{
    AddSource, GoCompare, OpenCompareBase, OpenComparison, OpenTrace, SwapComparison,
    WorkbenchCommand,
};
use crate::session::{format_count, format_duration, format_source};
use crate::style;
use crate::theme::TimeUnit;

fn caption(text: String) -> impl IntoElement {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_middle()
        .child(text)
}

/// Keep the extension in the truncation affix. GPUI measures the whole label
/// as one run and elides at grapheme boundaries, including for CJK filenames.
fn file_caption(name: String) -> impl IntoElement {
    let overflow = match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (1..=9).contains(&ext.len())
                && ext.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            TextOverflow::Truncate(format!("….{ext}").into())
        }
        _ => TextOverflow::TruncateMiddle("…".into()),
    };
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_overflow(overflow)
        .child(name)
}

fn slot_path(slot: &SessionSlot) -> String {
    slot.session_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| t!("ui.session_menu.built_in_synthetic_trace").to_owned())
}

fn recent_files(mut menu: PopupMenu, paths: &[PathBuf], ws: &WeakEntity<Workspace>) -> PopupMenu {
    for (i, path) in paths.iter().cloned().enumerate() {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let directory = path
            .parent()
            .unwrap_or_else(|| std::path::Path::new(""))
            .display()
            .to_string();
        let full = path.display().to_string();
        let ws = ws.clone();
        menu = menu.item(
            PopupMenuItem::element(move |_, cx| {
                let theme = cx.theme();
                let hint = full.clone();
                div()
                    .id(("session-recent", i))
                    .flex()
                    .items_center()
                    .w(px(282.))
                    .gap_2()
                    .text_color(theme.foreground)
                    .text_size(style::TEXT)
                    .child(div().max_w(px(162.)).child(file_caption(name.clone())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(style::DETAIL)
                            .text_color(theme.muted_foreground)
                            .child(caption(directory.clone())),
                    )
                    .tooltip(move |window, cx| {
                        style::tooltip(hint.clone(), cx.theme())
                            .max_w(px(510.))
                            .build(window, cx)
                    })
                    .map(|row| style::popup(("session-recent-enter", i), row, px(-5.), cx.theme()))
            })
            .accessibility_label(path.display().to_string())
            .on_click(move |_, _, cx| {
                let _ = ws.update(cx, |ws, cx| ws.load_path(path.clone(), false, cx));
            }),
        );
    }
    menu
}

fn details(slot: &SessionSlot, unit: TimeUnit, side: &'static str) -> PopupMenuItem {
    let session = &slot.session;
    let path = slot_path(slot);
    let (frames, slices) = match slot.jfr_counts() {
        Some((events, samples)) => (
            (t!("ui.sources.samples"), samples),
            (t!("ui.sources.events"), events),
        ),
        None => (
            (t!("ui.common.frames"), session.frames.len()),
            (t!("ui.session_menu.slices"), session.total_slice_count()),
        ),
    };
    let values = [
        (
            t!("ui.session_menu.format"),
            format_source(session.source_format).to_owned(),
        ),
        (t!("common.duration"), duration(slot, unit)),
        (frames.0, format_count(frames.1 as u64)),
        (
            t!("ui.common.tracks"),
            format_count(session.tracks.len() as u64),
        ),
        (slices.0, format_count(slices.1 as u64)),
        (
            t!("ui.session_menu.linked_captures"),
            slot.linked_assets.len().to_string(),
        ),
    ];
    PopupMenuItem::element(move |_, cx| {
        let theme = cx.theme();
        let hint = path.clone();
        div()
            .w(px(270.))
            .flex()
            .flex_col()
            .gap_0p5()
            .text_size(style::TEXT)
            .text_color(theme.foreground)
            .child(
                div()
                    .id(side)
                    .font_weight(FontWeight::MEDIUM)
                    .child(caption(format!("{}  {path}", tr(side))))
                    .tooltip(move |window, cx| {
                        style::tooltip(hint.clone(), cx.theme())
                            .max_w(px(510.))
                            .build(window, cx)
                    }),
            )
            .children(values.iter().map(|(label, value)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(19.))
                    .child(div().text_color(theme.muted_foreground).child(*label))
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(value.clone()),
                    )
            }))
            .map(|rows| {
                style::popup(
                    format!("session-details-{side}-enter"),
                    rows,
                    px(-5.),
                    cx.theme(),
                )
            })
    })
    .disabled(true)
}

fn duration(slot: &SessionSlot, unit: TimeUnit) -> String {
    format_duration(
        slot.session.end_ns.saturating_sub(slot.session.start_ns) as f64,
        unit,
    )
}

fn file_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = ws.upgrade() else {
        return menu;
    };
    let view = entity.read(cx);
    let base = view.has_loaded_session.then_some(&view.base);
    let head = view.comparison.as_ref();
    let workspace_slot =
        (view.page == AppPage::Workspace && view.has_loaded_session).then(|| view.active_slot());
    let unit = view.prefs.time_unit;
    let recent = view.prefs.recent_files.clone();
    let mut menu = menu
        .min_w(px(266.))
        .max_w(px(310.))
        .accessibility_label(t!("ui.session_menu.session"))
        .action_context(view.focus.clone());
    if let (None, Some(base), Some(head)) = (workspace_slot, base, head) {
        let rows = [(t!("ui.common.base"), base), (t!("ui.common.head"), head)]
            .map(|(side, slot)| (side, slot.label(), duration(slot, unit)));
        menu = menu
            .item(
                PopupMenuItem::element(move |_, cx| {
                    let theme = cx.theme();
                    div()
                        .w(px(235.))
                        .py_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(style::TEXT)
                        .text_color(theme.muted_foreground)
                        .children(rows.iter().map(|(side, name, time)| {
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(32.)).child(*side))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .text_color(theme.foreground)
                                        .child(file_caption(name.clone())),
                                )
                                .child(div().text_size(style::DETAIL).child(time.clone()))
                        }))
                })
                .disabled(true),
            )
            .separator();
    } else if let Some(slot) = workspace_slot.or(base).or(head) {
        let summary = if let Some((events, samples)) = slot.jfr_counts() {
            tf!(
                "ui.session_menu.jfr",
                events = format_count(events as u64),
                samples = format_count(samples as u64),
                duration = duration(slot, unit)
            )
        } else {
            tf!(
                "ui.session_menu.frames",
                p0 = format_source(slot.session.source_format),
                p1 = format_count(slot.session.frames.len() as u64),
                p2 = duration(slot, unit)
            )
        };
        let title = slot.label();
        menu = menu
            .item(
                PopupMenuItem::element(move |_, cx| {
                    let theme = cx.theme();
                    div()
                        .w(px(235.))
                        .py_1()
                        .flex()
                        .flex_col()
                        .text_size(style::TEXT)
                        .text_color(theme.foreground)
                        .font_weight(FontWeight::MEDIUM)
                        .child(caption(title.clone()))
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .text_size(style::DETAIL)
                                .child(summary.clone()),
                        )
                })
                .disabled(true),
            )
            .separator();
    }
    if base.is_some() && head.is_some() {
        menu = menu
            .menu_with_icon(
                t!("ui.session_menu.show_comparison"),
                IconName::GitCompare,
                Box::new(GoCompare),
            )
            .menu_with_icon(
                t!("ui.session_menu.replace_base"),
                IconName::FolderOpen,
                Box::new(OpenCompareBase),
            )
            .menu_with_icon(
                t!("ui.session_menu.replace_head"),
                IconName::FolderOpen,
                Box::new(OpenComparison),
            )
            .menu_with_icon(
                t!("ui.common.swap_base_and_head"),
                IconName::ArrowLeftRight,
                Box::new(SwapComparison),
            );
    } else {
        menu = menu
            .menu_with_icon(
                t!("ui.common.open_trace"),
                IconName::FolderOpen,
                Box::new(OpenTrace),
            )
            .menu_with_icon(
                t!("ui.session_menu.compare_with"),
                IconName::GitCompare,
                Box::new(OpenComparison),
            );
    }
    if view.has_loaded_session {
        menu = menu.menu_with_icon(t!("ui.sources.add"), IconName::Plus, Box::new(AddSource));
    }
    let info = if let Some(slot) = workspace_slot {
        [Some(details(slot, unit, t!("ui.common.timeline"))), None]
    } else {
        [
            base.map(|slot| details(slot, unit, "Base")),
            head.map(|slot| details(slot, unit, "Head")),
        ]
    };
    if !recent.is_empty() {
        let ws = ws.clone();
        menu = menu.submenu_with_icon(
            Some(Icon::new(IconName::Clock)),
            t!("ui.common.recent_files"),
            window,
            cx,
            move |menu, _, _| recent_files(menu, &recent, &ws),
        );
    }
    menu = menu.separator();
    if info.iter().any(Option::is_some) {
        let submenu = PopupMenu::build(window, cx, |menu, _, _| {
            info.into_iter()
                .flatten()
                .enumerate()
                .fold(menu, |menu, (i, item)| {
                    menu.when(i > 0, |this| this.separator()).item(item)
                })
        });
        menu = menu.item(
            PopupMenuItem::submenu(t!("ui.session_menu.session_details"), submenu)
                .icon(IconName::Info),
        );
    }
    menu.menu_with_icon(
        t!("ui.session_menu.external_tools"),
        IconName::Wrench,
        Box::new(WorkbenchCommand::ExternalToolsSettings),
    )
}

impl Workspace {
    pub(super) fn session_menu(
        &self,
        layout: ToolbarLayout,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let ws = cx.weak_entity();
        let base = self.has_loaded_session.then_some(&self.base);
        let head = self.comparison.as_ref();
        let pair = self.page == AppPage::Compare && base.is_some() && head.is_some();
        let slot = if self.page == AppPage::Workspace && self.has_loaded_session {
            Some(self.active_slot())
        } else {
            base.or(head)
        };
        let icon = if pair {
            IconName::GitCompare
        } else {
            match slot.map(|slot| slot.session.source_format) {
                None => IconName::FolderOpen,
                Some(SourceFormat::Manifest) => IconName::Files,
                Some(
                    SourceFormat::PresentMon
                    | SourceFormat::FrameLog
                    | SourceFormat::MangoHud
                    | SourceFormat::TracyCsv,
                ) => IconName::FileSpreadsheet,
                _ => IconName::FileChartLine,
            }
        };
        let name = slot.map_or_else(|| t!("ui.common.open_trace").to_owned(), SessionSlot::label);
        let second = head.filter(|_| pair).map(SessionSlot::label);
        let hint = match (slot, head) {
            (Some(base), Some(head)) if pair => {
                tf!(
                    "ui.session_menu.base_head",
                    p0 = slot_path(base),
                    p1 = slot_path(head)
                )
            }
            (Some(slot), _) => tf!("ui.session_menu.session_menu", v = slot_path(slot)),
            _ => t!("ui.session_menu.open_a_trace_or_compare_captures").to_owned(),
        };
        let label = div()
            .flex()
            .min_w_0()
            .max_w(layout.filename)
            .gap_1p5()
            .items_center()
            .whitespace_nowrap()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(file_caption(if pair && layout.compact {
                t!("ui.common.base").into()
            } else {
                name
            }))
            .when_some(second, |row, other| {
                row.child(
                    Icon::new(IconName::ArrowLeftRight)
                        .size_3p5()
                        .text_color(theme.muted_foreground),
                )
                .child(file_caption(if layout.compact {
                    t!("ui.common.head").into()
                } else {
                    other
                }))
            });
        let trigger = style::button("session-menu")
            .custom(
                ButtonCustomVariant::new(cx)
                    .foreground(theme.foreground)
                    .hover(theme.accent)
                    .active(theme.sidebar_accent),
            )
            .h(style::TITLE_BUTTON)
            .px_1p5()
            .accessibility_label(hint.clone())
            .tooltip(hint)
            .child(Icon::new(icon).size_4().text_color(theme.muted_foreground))
            .child(label)
            .child(
                Icon::new(IconName::ChevronDown)
                    .size_3p5()
                    .text_color(theme.muted_foreground),
            );
        Popover::new("session-popover")
            .appearance(false)
            .overlay_closable(false)
            .trigger(trigger)
            .content(move |_, window, cx| {
                // Keep keyboard selection and focus across frames, rebuild on the next open.
                let popover = cx.weak_entity();
                let menu = window.use_keyed_state("session-popup", cx, |window, cx| {
                    let menu = PopupMenu::build(window, cx, |menu, window, cx| {
                        file_menu(menu, &ws, window, cx)
                    });
                    menu.focus_handle(cx).focus(window, cx);
                    window
                        .subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
                            let _ = popover.update(cx, |state, cx| state.dismiss(window, cx));
                        })
                        .detach();
                    menu
                });
                style::popup(
                    "session-menu-enter",
                    div().child(menu.read(cx).clone()),
                    px(-10.),
                    cx.theme(),
                )
            })
    }
}
