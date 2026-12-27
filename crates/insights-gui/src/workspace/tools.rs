use super::Workspace;
use gpui_kit::{App, Context};
use insights_i18n::{t, tf};
use insights_tools::{
    ToolKind, discover_all,
    downloads::{self, Action, DownloadStatus, InstallProgress, Package, Scope},
    process::CancelToken,
};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ToolAction {
    Check,
    Manage(Scope, Action),
}

pub(crate) struct ToolRow {
    pub status: DownloadStatus,
    pub latest: Option<String>,
    pub running: Option<(ToolAction, CancelToken)>,
    pub progress: Option<InstallProgress>,
    pub error: Option<(ToolAction, String)>,
    pub overrides: Vec<(ToolKind, PathBuf)>,
}

impl ToolRow {
    pub fn saved_path(&self, kind: ToolKind) -> Option<&Path> {
        self.overrides
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, path)| path.as_path())
    }

    pub fn scan() -> Vec<Self> {
        downloads::scan()
            .into_iter()
            .map(|status| Self {
                overrides: status
                    .package
                    .components
                    .iter()
                    .copied()
                    .filter_map(|kind| Some((kind, insights_tools::saved_path(kind)?)))
                    .collect(),
                status,
                latest: None,
                running: None,
                progress: None,
                error: None,
            })
            .collect()
    }
}

impl Drop for ToolRow {
    fn drop(&mut self) {
        if let Some((_, token)) = &self.running {
            token.cancel();
        }
    }
}

impl Workspace {
    pub(crate) fn rescan_bridge_tools(&mut self, cx: &mut Context<Self>) {
        self.bridge_tools = std::rc::Rc::new(discover_all());
        let count = self.bridge_tools.len();
        // The platform catalog is stable. Preserve in-flight jobs and any
        // explicit update checks when local paths change.
        for (old, mut new) in self.downloads.iter_mut().zip(ToolRow::scan()) {
            debug_assert_eq!(old.status.package, new.status.package);
            // A copied admin command may have completed outside the application.
            if let Some((ToolAction::Manage(scope, _), _)) = &old.error
                && old.status.instances.iter().find(|i| i.scope == *scope)
                    != new.status.instances.iter().find(|i| i.scope == *scope)
            {
                old.error = None;
            }
            std::mem::swap(&mut old.status, &mut new.status);
            std::mem::swap(&mut old.overrides, &mut new.overrides);
        }
        self.status_message = Some(tf!(
            "ui.workspace.tool_scan_complete_detected",
            count = count
        ));
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        App::notify(cx, self.settings.entity_id());
        cx.notify();
        if self
            .bridge_tools
            .iter()
            .any(|tool| tool.kind == ToolKind::TraceProcessor)
            && let Some((target, path, no_cache)) = self.pending_tp_retry.take()
        {
            self.start_load(target, Some(path), no_cache, cx);
        }
    }

    pub(crate) fn check_updates(&mut self, cx: &mut Context<Self>) {
        for package in downloads::packages().filter(|p| p.downloadable() && p.update_checkable()) {
            self.manage_tool(package, ToolAction::Check, cx);
        }
    }

    pub(crate) fn manage_tool(
        &mut self,
        package: Package,
        action: ToolAction,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self
            .downloads
            .iter_mut()
            .find(|r| r.status.package == package)
        else {
            return;
        };
        if row.running.is_some() {
            return;
        }
        let token = CancelToken::new();
        row.running = Some((action, token.clone()));
        row.error = None;
        let name = package.name;
        self.status_message = Some(match action {
            ToolAction::Check => t!("ui.settings.checking").into(),
            ToolAction::Manage(_, Action::Install) => tf!("ui.load.downloading_tool", name = name),
            ToolAction::Manage(_, Action::Uninstall) => tf!("ui.settings.removing", name = name),
            ToolAction::Manage(_, Action::Terminal(_)) => tf!("ui.load.updating_path", name = name),
        });
        App::notify(cx, self.settings.entity_id());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            match action {
                ToolAction::Check => package.latest_version(&token).map(Some),
                ToolAction::Manage(scope, operation) => {
                    package.apply(scope, operation, &token).map(|()| None)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            if let ToolAction::Manage(scope, Action::Install) = action {
                while !task.is_ready() {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(200))
                        .await;
                    if task.is_ready() {
                        break;
                    }
                    let progress = cx
                        .background_executor()
                        .spawn(async move { package.progress(scope) })
                        .await;
                    let _ = this.update(cx, |ws, cx| {
                        if let Some(row) = ws
                            .downloads
                            .iter_mut()
                            .find(|r| r.status.package == package)
                            && row.progress != progress
                        {
                            row.progress = progress;
                            App::notify(cx, ws.settings.entity_id());
                        }
                    });
                }
            }
            let result = task.await;
            let _ = this.update(cx, |ws, cx| {
                if action != ToolAction::Check {
                    ws.rescan_bridge_tools(cx);
                }
                let Some(row) = ws
                    .downloads
                    .iter_mut()
                    .find(|r| r.status.package == package)
                else {
                    return;
                };
                let cancelled = row
                    .running
                    .take()
                    .is_some_and(|(_, token)| token.is_cancelled());
                row.progress = None;
                let message = match result {
                    Ok(Some(version)) => {
                        row.latest = Some(version);
                        if ws
                            .downloads
                            .iter()
                            .any(|r| matches!(r.running, Some((ToolAction::Check, _))))
                        {
                            t!("ui.settings.checking").to_owned()
                        } else {
                            t!("ui.settings.checked").to_owned()
                        }
                    }
                    Ok(None) => match action {
                        ToolAction::Manage(scope, Action::Install) => {
                            row.latest = row
                                .status
                                .instances
                                .iter()
                                .find(|i| i.scope == scope)
                                .map(|i| i.version.clone());
                            tf!("ui.settings.installed", name = name)
                        }
                        ToolAction::Manage(_, Action::Uninstall) => {
                            tf!("ui.settings.removed", name = name)
                        }
                        _ => tf!("ui.load.updated_path", name = name),
                    },
                    Err(_) if cancelled => t!("ui.settings.cancelled").into(),
                    Err(err) => {
                        row.error = Some((action, err.to_string()));
                        tf!("ui.load.tool_action_failed", name = name, err = err)
                    }
                };
                ws.status_message = Some(message);
                App::notify(cx, ws.settings.entity_id());
                cx.notify();
            });
        })
        .detach();
    }
}
