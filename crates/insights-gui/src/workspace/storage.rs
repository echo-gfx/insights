//! Directory selections and potentially large file operations stay off the UI thread.
use super::{AppPage, SettingsPage, ToolAction, Workspace};
use crate::session::format_file_size;
use gpui_kit::{App, Context, Task, Window};
use insights_i18n::{t, tf};
use insights_tools::{
    cache::{self, CacheStats},
    storage::{Change, Existing, Location},
};
use std::path::{Path, PathBuf};

pub(crate) struct Storage {
    pub cache: CacheStats,
    pub tools: Option<PathBuf>,
    pub changing: Option<Location>,
    defaults: [Option<PathBuf>; 2],
    refresh: Option<Task<()>>,
}

impl Storage {
    pub(super) fn new() -> Self {
        Self {
            cache: CacheStats {
                root: Location::DecodeCache.directory(),
                ..Default::default()
            },
            tools: Location::UserTools.directory(),
            defaults: [
                Location::DecodeCache.default_dir(),
                Location::UserTools.default_dir(),
            ],
            changing: None,
            refresh: None,
        }
    }

    pub(crate) fn path(&self, location: Location) -> Option<&Path> {
        match location {
            Location::DecodeCache => self.cache.root.as_deref(),
            Location::UserTools => self.tools.as_deref(),
        }
    }

    pub(crate) fn can_reset(&self, location: Location) -> bool {
        let default = match location {
            Location::DecodeCache => &self.defaults[0],
            Location::UserTools => &self.defaults[1],
        };
        default.is_some() && self.path(location) != default.as_deref()
    }
}

impl Workspace {
    pub(super) fn refresh_storage(&mut self, cx: &mut Context<Self>) {
        if self.page != AppPage::Settings || self.storage.changing.is_some() {
            return;
        }
        let scan = cx
            .background_executor()
            .spawn(async { (cache::decode_cache_stats(), Location::UserTools.directory()) });
        self.storage.refresh = Some(cx.spawn(async move |this, cx| {
            let (cache, tools) = scan.await;
            let _ = this.update(cx, |ws, cx| {
                ws.storage.cache = cache;
                ws.storage.tools = tools;
                App::notify(cx, ws.settings.entity_id());
            });
        }));
    }

    pub(crate) fn storage_available(&self, location: Location) -> bool {
        self.storage.changing.is_none()
            && self.active_load().is_none()
            && (location == Location::DecodeCache
                || !self
                    .downloads
                    .iter()
                    .any(|row| matches!(row.running, Some((ToolAction::Manage(..), _)))))
    }

    fn storage_operation(&mut self, location: Option<Location>, cx: &mut Context<Self>) {
        self.storage.refresh = None;
        self.storage.changing = location;
        if location.is_none() {
            self.refresh_storage(cx);
        }
        App::notify(cx, self.settings.entity_id());
        cx.notify();
    }

    pub(crate) fn choose_directory(
        &mut self,
        location: Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = match location {
            Location::DecodeCache => t!("ui.settings.choose_cache"),
            Location::UserTools => t!("ui.settings.choose_tools"),
        };
        let mut dialog = rfd::AsyncFileDialog::new().set_title(title);
        if let Some(path) = self.storage.path(location)
            && let Some(parent) = path.ancestors().find(|p| p.is_dir())
        {
            dialog = dialog.set_directory(parent);
        }
        cx.spawn_in(window, async move |this, cx| {
            if let Some(folder) = dialog.pick_folder().await {
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        ws.change_directory(
                            location,
                            Some(folder.path().to_owned()),
                            Existing::Ask,
                            window,
                            cx,
                        );
                    });
                });
            }
        })
        .detach();
    }

    pub(crate) fn change_directory(
        &mut self,
        location: Location,
        selected: Option<PathBuf>,
        mode: Existing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.storage_available(location) {
            return;
        }
        let previous = self.storage.path(location).map(Path::to_owned);
        self.storage_operation(Some(location), cx);
        let target = selected.clone();
        let task = cx
            .background_executor()
            .spawn(async move { location.change(previous.as_deref(), target.as_deref(), mode) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.storage_operation(None, cx);
                if matches!(result, Ok(Change::NeedsChoice)) {
                    SettingsPage::confirm_directory(this.clone(), location, selected, window, cx);
                    return;
                }
                if result.is_ok() && location == Location::UserTools {
                    ws.rescan_bridge_tools(cx);
                }
                ws.status_message = match result {
                    Ok(Change::OriginalsRemain) => Some(t!("ui.settings.originals_remain").into()),
                    Err(err) => Some(tf!("ui.settings.change_failed", err = err)),
                    _ => None,
                };
            });
        })
        .detach();
    }

    pub(crate) fn clear_decode_cache(&mut self, cx: &mut Context<Self>) {
        if !self.storage_available(Location::DecodeCache) {
            return;
        }
        self.storage_operation(Some(Location::DecodeCache), cx);
        let task = cx
            .background_executor()
            .spawn(async { cache::clear_decode_caches() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |ws, cx| {
                ws.status_message = Some(match result {
                    Ok(cleared) => tf!(
                        "ui.settings.cleared_decode_cache",
                        size = format_file_size(cleared.bytes)
                    ),
                    Err(err) => tf!("ui.settings.failed_clear_decode_cache", err = err),
                });
                ws.storage_operation(None, cx);
            });
        })
        .detach();
    }
}
