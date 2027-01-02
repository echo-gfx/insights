//! The title bar has one menu trigger for opening and switching recordings.
//! Build the file actions and session metadata only when the menu opens.
mod popup;

use insights_i18n::{t, tf};
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::base::Popover;
use gpui_kit::component::{
    Icon, Selectable,
    button::{ButtonCustomVariant, ButtonVariants},
    theme::ActiveTheme,
};
use gpui_kit::{
    App, Context, Div, FontWeight, IntoElement, Pixels, Role, SharedString, TestSupportExt,
    TextOverflow, Window, div, prelude::*, px,
};
use insights_model::SourceFormat;

use super::{AppPage, SessionSlot, Workspace, toolbar::ToolbarLayout};
use crate::session::{format_count, format_duration, format_source};
use crate::style;
use crate::theme::TimeUnit;
use popup::SessionMenu;

fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_middle()
        .child(text.into())
}

/// Keep the extension in the truncation affix. GPUI measures the whole label
/// as one run and elides at grapheme boundaries, including for CJK filenames.
fn file_caption(name: impl Into<SharedString>) -> Div {
    let name = name.into();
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
    caption(name).text_overflow(overflow)
}

pub(crate) fn slot_path(slot: &SessionSlot) -> String {
    slot.session_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| match slot.session.source_format {
            SourceFormat::Synthetic => t!("ui.session_menu.built_in_synthetic_trace").to_owned(),
            format => format_source(format).to_owned(),
        })
}

fn session_icon(format: SourceFormat) -> IconName {
    match format {
        SourceFormat::Manifest => IconName::Files,
        SourceFormat::PresentMon
        | SourceFormat::FrameLog
        | SourceFormat::MangoHud
        | SourceFormat::TracyCsv => IconName::FileSpreadsheet,
        _ => IconName::FileChartLine,
    }
}

/// For duplicate names, include just enough trailing folders to identify the file.
fn distinct_path<'a, 'b>(
    path: &'a Path,
    paths: impl IntoIterator<Item = &'b Path>,
) -> Option<&'a Path> {
    let shared = paths
        .into_iter()
        .filter(|other| *other != path && other.file_name() == path.file_name())
        .map(|other| {
            path.components()
                .rev()
                .zip(other.components().rev())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()?;
    Some(
        path.ancestors()
            .nth(shared + 1)
            .and_then(|prefix| path.strip_prefix(prefix).ok())
            .unwrap_or(path),
    )
}

pub(crate) fn session_name(slot: &SessionSlot, other: Option<&SessionSlot>) -> String {
    if let Some(path) = slot.session_path.as_deref()
        && let Some(other) = other.and_then(|s| s.session_path.as_deref())
        && let Some(tail) = distinct_path(path, [other])
    {
        let mut parts = tail.components();
        if let (Some(first), Some(last)) = (parts.next(), parts.next_back())
            && parts.next().is_some()
        {
            return Path::new(first.as_os_str())
                .join("…")
                .join(last.as_os_str())
                .display()
                .to_string();
        }
        return tail.display().to_string();
    }
    slot.label()
}

fn recent_file(
    path: &Path,
    paths: &[PathBuf],
    selected: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    use insights_ingest::manifest::ManifestAssetKind;

    let theme = cx.theme();
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    let directory = distinct_path(path, paths.iter().map(PathBuf::as_path))
        .filter(|tail| *tail != path)
        .and_then(Path::parent)
        .map(|dir| Path::new("…").join(dir).display().to_string())
        .unwrap_or_else(|| path.parent().unwrap_or(Path::new("")).display().to_string());
    let full = path.display().to_string();
    let icon = match ManifestAssetKind::from_path(path) {
        ManifestAssetKind::Csv | ManifestAssetKind::PresentMon => IconName::FileSpreadsheet,
        ManifestAssetKind::ChromeTrace if name.ends_with(".manifest.json") => IconName::Files,
        ManifestAssetKind::ChromeTrace => IconName::FileBraces,
        ManifestAssetKind::Attachment => IconName::File,
        _ => IconName::FileChartLine,
    };
    div()
        .id("recording-path")
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_2()
        .child(Icon::new(icon).size_4().text_color(if selected {
            theme.primary
        } else {
            theme.muted_foreground
        }))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .line_height(px(18.))
                .child(file_caption(name))
                .when(!directory.is_empty(), |row| {
                    row.child(
                        div()
                            .line_height(px(16.))
                            .text_size(style::TEXT)
                            .text_color(theme.muted_foreground)
                            .child(caption(directory)),
                    )
                }),
        )
        .tooltip(move |window, cx| {
            style::tooltip(full.clone(), cx.theme())
                .max_w(px(510.))
                .build(window, cx)
        })
}

struct SessionInfo {
    side: &'static str,
    path: SharedString,
    values: [Option<SharedString>; 9],
}

impl SessionInfo {
    fn new(
        side: &'static str,
        slot: &SessionSlot,
        other: Option<&SessionSlot>,
        unit: TimeUnit,
    ) -> Self {
        let session = &slot.session;
        let duration = session.end_ns.saturating_sub(session.start_ns);
        let jfr = slot.jfr_counts();
        let count = |n: usize| SharedString::from(format_count(n as u64));
        Self {
            side,
            path: slot_path(slot).into(),
            values: [
                Some(session_name(slot, other).into()),
                Some(format_source(session.source_format).into()),
                Some(format_duration(duration as f64, unit).into()),
                jfr.is_none().then(|| count(session.frames.len())),
                Some(count(session.tracks.len())),
                jfr.is_none().then(|| count(session.total_slice_count())),
                jfr.map(|(events, _)| count(events)),
                jfr.map(|(_, samples)| count(samples)),
                Some(count(slot.linked_assets.len())),
            ],
        }
    }
}

fn details(
    data: &[SessionInfo],
    width: Pixels,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let pair = data.len() == 2;
    let gap = px(8.);
    let label_width = px(104.);
    let value_width = (width - gap * 2. - label_width) / data.len() as f32 - gap;
    let fields = [
        t!("ui.session_menu.file"),
        t!("ui.session_menu.format"),
        t!("common.duration"),
        t!("ui.common.frames"),
        t!("ui.common.tracks"),
        t!("ui.session_menu.slices"),
        t!("ui.sources.events"),
        t!("ui.sources.samples"),
        t!("ui.session_menu.linked_captures"),
    ];
    let row = || div().w_full().flex().items_center().gap(gap).h(px(22.));
    div()
        .id("session-details")
        .test_support()
        .role(Role::Group)
        .aria_label(t!("ui.session_menu.session_details"))
        .w_full()
        .flex()
        .flex_col()
        .px(gap)
        .py_1()
        .text_size(style::TEXT)
        .when(pair, |panel| {
            panel.child(
                row()
                    .font_weight(FontWeight::MEDIUM)
                    .child(div().w(label_width))
                    .children(
                        data.iter()
                            .map(|slot| div().flex_1().text_right().child(slot.side)),
                    ),
            )
        })
        .children(
            fields
                .into_iter()
                .enumerate()
                .filter(|(i, _)| data.iter().any(|slot| slot.values[*i].is_some()))
                .map(|(i, title)| {
                    row()
                        .child(
                            div()
                                .w(label_width)
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(theme.muted_foreground)
                                .child(title),
                        )
                        .children(data.iter().enumerate().map(|(col, slot)| {
                            let value = slot.values[i].clone().unwrap_or_else(|| "—".into());
                            let full = if i == 0 { &slot.path } else { &value };
                            let label = if pair {
                                format!("{} · {title}", slot.side)
                            } else {
                                title.to_owned()
                            };
                            let show_hint = i == 0
                                || window
                                    .text_system()
                                    .layout_line(
                                        value.clone(),
                                        style::TEXT,
                                        &[window.text_style().to_run(value.len())],
                                        None,
                                    )
                                    .width
                                    > value_width;
                            div()
                                .id(("session-field", i * 2 + col))
                                .test_support()
                                .role(Role::Label)
                                .aria_label(label)
                                .aria_value(full.clone())
                                .min_w_0()
                                .flex_1()
                                .text_right()
                                .child(if i == 0 {
                                    file_caption(value.clone())
                                } else {
                                    caption(value.clone())
                                })
                                .when(show_hint, |cell| {
                                    let hint = full.clone();
                                    cell.tooltip(move |window, cx| {
                                        style::tooltip(hint.clone(), cx.theme())
                                            .max_w(px(510.))
                                            .build(window, cx)
                                    })
                                })
                        }))
                }),
        )
}

impl Workspace {
    fn menu_slots(&self) -> (Option<&SessionSlot>, Option<&SessionSlot>) {
        if self.page == AppPage::Workspace && self.has_loaded_session {
            (Some(self.active_slot()), None)
        } else {
            (
                self.has_loaded_session.then_some(&self.base),
                self.comparison.as_ref(),
            )
        }
    }

    pub(super) fn session_menu(
        &self,
        layout: ToolbarLayout,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let ws = cx.weak_entity();
        let (base, head) = self.menu_slots();
        let label = div()
            .flex()
            .min_w_0()
            .max_w(layout.filename)
            .gap_1p5()
            .items_center()
            .whitespace_nowrap()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM);
        let (icon, label, hint) = match (base, head) {
            (Some(base), Some(head)) if self.page == AppPage::Compare => {
                let pair_name = |slot, other| {
                    let name = session_name(slot, Some(other));
                    if layout.compact {
                        // A fixed extension can consume an entire narrow label.
                        caption(name)
                    } else {
                        file_caption(name)
                    }
                };
                (
                    IconName::GitCompare,
                    label
                        .when(layout.compact, |el| el.text_size(style::TEXT).gap_1())
                        .child(pair_name(base, head))
                        .child(
                            Icon::new(IconName::ArrowLeftRight)
                                .size_3p5()
                                .text_color(theme.muted_foreground),
                        )
                        .child(pair_name(head, base)),
                    tf!(
                        "ui.session_menu.base_head",
                        p0 = slot_path(base),
                        p1 = slot_path(head)
                    ),
                )
            }
            (Some(slot), _) | (None, Some(slot)) => (
                session_icon(slot.session.source_format),
                label.child(file_caption(slot.label())),
                tf!("ui.session_menu.session_menu", v = slot_path(slot)),
            ),
            (None, None) => {
                let title = t!("ui.session_menu.open_trace");
                (IconName::FolderOpen, label.child(title), title.to_owned())
            }
        };
        let trigger = style::button("session-menu")
            .custom(
                ButtonCustomVariant::new(cx)
                    .foreground(theme.foreground)
                    .hover(theme.accent)
                    .active(theme.sidebar_accent),
            )
            .h(style::SEARCH)
            .px_2()
            .rounded(px(6.))
            .accessibility_label(hint.clone())
            .child(Icon::new(icon).size_4().text_color(theme.muted_foreground))
            .child(label)
            .child(
                Icon::new(IconName::ChevronDown)
                    .size_3p5()
                    .text_color(theme.muted_foreground),
            );
        let loaded = base.is_some() || head.is_some();
        Popover::new("session-popover")
            .offset(px(6.))
            .trigger_with(move |open, _, _| {
                trigger
                    .open(open)
                    .aria_expanded(open)
                    .when(loaded && !open, |button| button.tooltip(hint))
                    .into_any_element()
            })
            .content(move |_, window, cx| {
                let popover = cx.weak_entity();
                let menu = window.use_keyed_state("session-popup", cx, |window, cx| {
                    SessionMenu::new(ws, popover, window, cx)
                });
                style::popup("session-menu-enter", div().child(menu), px(-4.), cx.theme())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_menu_distinguishes_same_named_recordings_by_directory() {
        let paths = [
            Path::new("captures/before/1080p/frame/trace.json"),
            Path::new("captures/after/1080p/frame/trace.json"),
            Path::new("archive/legacy/trace.json"),
            Path::new("captures/frame.csv"),
        ];
        assert_eq!(
            distinct_path(paths[0], paths),
            Some(Path::new("before/1080p/frame/trace.json"))
        );
        assert_eq!(
            distinct_path(paths[1], paths),
            Some(Path::new("after/1080p/frame/trace.json"))
        );
        assert_eq!(
            distinct_path(paths[2], paths),
            Some(Path::new("legacy/trace.json"))
        );
        assert_eq!(distinct_path(paths[3], paths), None);
        assert_eq!(distinct_path(paths[0], [paths[0]]), None);
    }
}
