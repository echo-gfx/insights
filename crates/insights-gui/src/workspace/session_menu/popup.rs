//! One focus target for the menu. The file list scrolls independently of its actions.
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::base::{MotionReveal, PopoverState};
use gpui_kit::component::{Icon, scroll::ScrollableElement, theme::ActiveTheme};
use gpui_kit::{
    Action, App, Context, ElementId, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Pixels,
    Render, Role, ScrollHandle, TestSupportExt, WeakEntity, Window, div, prelude::*, px,
};
use insights_i18n::t;

use super::{AppPage, SessionInfo, Workspace, details, recent_file};
use crate::actions::{
    AddSource, GoCompare, GoWorkspace, OpenCompareBase, OpenComparison, OpenTrace,
};
use crate::style;
use crate::workspace::toolbar::shortcut;

const ACTION_HEIGHT: Pixels = px(32.);
const HEADING_HEIGHT: Pixels = px(26.);
const DIVIDER_HEIGHT: Pixels = px(9.);
const INSET: Pixels = px(5.);
const WIDTH: Pixels = px(336.);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Open,
    AddSource,
    ReplaceBase,
    ReplaceHead,
    ShowComparison,
    History,
    Details,
    File(usize),
}

impl Item {
    fn action(self) -> Option<&'static dyn Action> {
        match self {
            Self::Open => Some(&OpenTrace),
            Self::AddSource => Some(&AddSource),
            Self::ReplaceBase => Some(&OpenCompareBase),
            Self::ReplaceHead => Some(&OpenComparison),
            Self::ShowComparison => Some(&GoCompare),
            _ => None,
        }
    }
}

pub(super) struct SessionMenu {
    workspace: WeakEntity<Workspace>,
    popover: WeakEntity<PopoverState>,
    focus: FocusHandle,
    actions: &'static [Item],
    sessions: Vec<SessionInfo>,
    paths: Vec<PathBuf>,
    expanded: Option<Item>,
    selected: Option<Item>,
    scroll: ScrollHandle,
}

impl SessionMenu {
    pub(super) fn new(
        workspace: WeakEntity<Workspace>,
        popover: WeakEntity<PopoverState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        cx.on_blur(&focus, window, |menu, window, cx| {
            let popup = menu.popover.clone();
            window.defer(cx, move |window, cx| {
                let _ = popup.update(cx, |state, cx| state.dismiss(window, cx));
            });
        })
        .detach();
        focus.focus(window, cx);
        // Snapshot the same recordings for actions and details. Counting slices on every
        // frame of a disclosure animation would scale with the number of tracks.
        let (sessions, actions, paths) = workspace
            .read_with(cx, |ws, _| {
                let (base, head) = ws.menu_slots();
                let unit = ws.prefs.time_unit;
                let sessions = [
                    base.map(|slot| SessionInfo::new(t!("ui.common.base"), slot, head, unit)),
                    head.map(|slot| SessionInfo::new(t!("ui.common.head"), slot, base, unit)),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
                let actions: &'static [Item] =
                    match (ws.has_loaded_session, ws.comparison.is_some(), ws.page) {
                        (false, _, _) => &[Item::Open],
                        (true, false, _) => &[Item::Open, Item::AddSource],
                        (true, true, AppPage::Compare) => {
                            &[Item::ReplaceBase, Item::ReplaceHead, Item::AddSource]
                        }
                        (true, true, _) => {
                            &[Item::ShowComparison, Item::ReplaceBase, Item::AddSource]
                        }
                    };
                (sessions, actions, ws.prefs.recent_files.clone())
            })
            .unwrap_or((Vec::new(), &[Item::Open], Vec::new()));
        Self {
            workspace,
            popover,
            focus,
            selected: window.last_input_was_keyboard().then_some(actions[0]),
            actions,
            sessions,
            paths,
            expanded: None,
            scroll: ScrollHandle::new(),
        }
    }

    /// Keep arrow navigation in the same order as the visible rows, skipping headings.
    fn items(&self) -> impl Iterator<Item = Item> + '_ {
        let loaded = !self.sessions.is_empty();
        let history = loaded && !self.paths.is_empty();
        let files = !loaded || self.expanded == Some(Item::History);
        self.actions
            .iter()
            .copied()
            .chain(history.then_some(Item::History))
            .chain((0..if files { self.paths.len() } else { 0 }).map(Item::File))
            .chain(loaded.then_some(Item::Details))
    }

    fn select(&mut self, item: Item, cx: &mut Context<Self>) {
        self.selected = Some(item);
        if let Item::File(index) = item {
            self.scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    fn dismiss(&self, window: &mut Window, cx: &mut App) {
        let _ = self
            .popover
            .update(cx, |popover, cx| popover.dismiss(window, cx));
    }

    // These workspace shortcuts can change the current recording or page
    // without moving focus away from the menu.
    fn forward<A: Action>(&mut self, _: &A, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
        cx.propagate();
    }

    fn activate(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(action) = item.action() {
            self.dismiss(window, cx);
            window.dispatch_action(action.boxed_clone(), cx);
        } else if let Item::File(index) = item {
            self.dismiss(window, cx);
            let path = self.paths[index].clone();
            let _ = self
                .workspace
                .update(cx, |ws, cx| ws.load_path(path, false, cx));
        } else {
            self.expanded = (self.expanded != Some(item)).then_some(item);
            self.scroll.scroll_to_top_of_item(0);
            self.select(item, cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.modified() {
            return;
        }
        match key.key.as_str() {
            "up" | "down" | "home" | "end" => {
                let items: Vec<_> = self.items().collect();
                let current = items.iter().position(|item| Some(*item) == self.selected);
                let len = items.len();
                let index = match key.key.as_str() {
                    "home" => 0,
                    "end" => len - 1,
                    "up" => (current.unwrap_or(0) + len - 1) % len,
                    _ => current.map_or(0, |i| (i + 1) % len),
                };
                self.select(items[index], cx);
            }
            "space" | "enter" => {
                if let Some(item) = self.selected {
                    self.activate(item, window, cx);
                }
            }
            "right" => {
                if let Some(item @ (Item::History | Item::Details)) = self.selected {
                    self.expanded = Some(item);
                    self.select(
                        if item == Item::History {
                            Item::File(0)
                        } else {
                            item
                        },
                        cx,
                    );
                }
            }
            "left" => {
                if let Some(item) = self.expanded.take() {
                    self.select(item, cx);
                }
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn row(&self, item: Item, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let selected = self.selected == Some(item);
        let open = self.expanded == Some(item);
        let row = |id: ElementId| {
            div()
                .id(id)
                .test_support()
                .role(Role::MenuItem)
                .aria_selected(selected)
                .when(selected, |row| row.aria_active_descendant())
                .flex_shrink_0()
                .w_full()
                .flex()
                .items_center()
                .px_2()
                .gap_2()
                .rounded(style::BUTTON_RADIUS)
                .when(selected, |row| {
                    row.bg(theme.popover.blend(theme.primary.opacity(0.16)))
                })
                .active(|row| row.bg(theme.popover.blend(theme.primary.opacity(0.24))))
                .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    if *hovered {
                        this.selected = Some(item);
                    } else if this.selected == Some(item) && !window.last_input_was_keyboard() {
                        this.selected = None;
                    } else {
                        return;
                    }
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.activate(item, window, cx);
                }))
        };
        let (id, label, icon) = match item {
            Item::Open => (
                "session-open",
                t!("ui.common.open_trace"),
                IconName::FolderOpen,
            ),
            Item::AddSource => ("session-add-source", t!("ui.sources.add"), IconName::Plus),
            Item::ReplaceBase => (
                "session-base",
                t!("ui.session_menu.replace_base"),
                IconName::FolderOpen,
            ),
            Item::ShowComparison => (
                "session-compare",
                t!("ui.session_menu.show_comparison"),
                IconName::GitCompare,
            ),
            Item::ReplaceHead => (
                "session-head",
                t!("ui.session_menu.replace_head"),
                IconName::GitCompare,
            ),
            Item::History => (
                "session-history",
                t!("ui.common.recent_files"),
                IconName::Clock,
            ),
            Item::Details => (
                "session-info",
                t!("ui.session_menu.session_details"),
                IconName::Info,
            ),
            Item::File(i) => {
                let path = &self.paths[i];
                return row(("session-recent", i).into())
                    .aria_label(path.display().to_string())
                    .h(Self::file_height(window))
                    .child(recent_file(path, &self.paths, selected, cx));
            }
        };
        let row = row(id.into())
            .h(ACTION_HEIGHT)
            .aria_label(label)
            .child(Icon::new(icon).size_4().text_color(if selected || open {
                theme.primary
            } else {
                theme.muted_foreground
            }))
            .child(div().flex_1().child(label));
        if let Some(action) = item.action() {
            row.child(shortcut(action, window, theme))
        } else {
            row.aria_expanded(open)
                .child(style::DisclosureIcon::new(id, open))
        }
    }

    fn file_height(window: &Window) -> Pixels {
        px(if window.viewport_size().height < px(520.) {
            40.
        } else {
            44.
        })
    }

    fn files(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        // Reserve the chrome first, then fit complete rows and a separate scrollbar gutter.
        let fixed = if self.sessions.is_empty() {
            ACTION_HEIGHT + HEADING_HEIGHT
        } else {
            ACTION_HEIGHT * (self.actions.len() + 2) as f32
        };
        let available = window.viewport_size().height
            - style::TITLE_HEIGHT
            - style::INSET
            - (INSET + px(1.)) * 2.
            - DIVIDER_HEIGHT
            - fixed;
        let row_height = Self::file_height(window);
        let visible = (available / row_height).floor().max(1.) as usize;
        let scrollable = self.paths.len() > visible;
        div()
            .relative()
            .w_full()
            .child(
                div()
                    .id("session-recent-list")
                    .test_support()
                    .h(row_height * visible.min(self.paths.len()) as f32)
                    .when(scrollable, |list| list.pr(px(10.)))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children((0..self.paths.len()).map(|i| self.row(Item::File(i), window, cx))),
            )
            .when(scrollable, |list| list.vertical_scrollbar(&self.scroll))
    }
}

impl Render for SessionMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let history = style::control_progress(
            "recent-reveal",
            self.expanded == Some(Item::History),
            window,
            cx,
        );
        let info = style::control_progress(
            "details-reveal",
            self.expanded == Some(Item::Details),
            window,
            cx,
        );
        let theme = cx.theme();
        let loaded = !self.sessions.is_empty();
        let compact = !loaded && self.paths.is_empty();
        let mut menu = div()
            .id("popup-menu")
            .test_support()
            .role(Role::Menu)
            .key_context("SessionMenu")
            .aria_label(t!("ui.session_menu.session"))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::forward::<GoWorkspace>))
            .on_action(cx.listener(Self::forward::<GoCompare>))
            .on_action(cx.listener(Self::forward::<OpenTrace>))
            .on_action(cx.listener(Self::forward::<AddSource>))
            .on_action(cx.listener(Self::forward::<OpenCompareBase>))
            .on_action(cx.listener(Self::forward::<OpenComparison>))
            .occlude()
            .flex()
            .flex_col()
            .w(if compact { px(240.) } else { WIDTH })
            .p(INSET)
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(style::SURFACE_RADIUS)
            .shadow_md()
            .text_size(px(13.))
            .text_color(theme.popover_foreground)
            .children(self.actions.iter().map(|item| self.row(*item, window, cx)))
            .when(!compact, |menu| {
                menu.child(
                    div()
                        .h(DIVIDER_HEIGHT)
                        .px_1()
                        .flex()
                        .items_center()
                        .child(div().h(px(1.)).w_full().bg(theme.border)),
                )
            });
        if !self.paths.is_empty() {
            if loaded {
                menu = menu
                    .child(self.row(Item::History, window, cx))
                    .child(MotionReveal::new(
                        "history",
                        history,
                        self.files(window, cx).into_any_element(),
                    ));
            } else {
                menu = menu
                    .child(
                        div()
                            .h(HEADING_HEIGHT)
                            .flex()
                            .items_center()
                            .px_2()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(style::TEXT)
                            .text_color(theme.muted_foreground)
                            .child(t!("ui.common.recent_files")),
                    )
                    .child(self.files(window, cx));
            }
        }
        if loaded {
            menu = menu
                .child(self.row(Item::Details, window, cx))
                .child(MotionReveal::new(
                    "details",
                    info,
                    details(&self.sessions, WIDTH - (INSET + px(1.)) * 2., window, cx)
                        .into_any_element(),
                ));
        }
        menu
    }
}
