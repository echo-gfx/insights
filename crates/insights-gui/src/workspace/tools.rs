use super::Workspace;
use gpui_kit::{App, Context, Task};
use insights_i18n::{t, tf};
use insights_tools::{
    ToolInstallation, ToolKind, discover_all,
    downloads::{self, Action, DownloadStatus, InstallProgress, Package, Scope},
    process::CancelToken,
};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ToolAction {
    Check,
    Manage(Scope, Action),
}

/// One indicator for all concurrent version requests. Dropping the last
/// request also drops the delayed task, including on a quick cancellation.
pub(crate) struct UpdateChecks {
    pub total: usize,
    pub done: usize,
    pub show_spinner: bool,
    failed: bool,
    cancelled: bool,
    _delay: Task<()>,
}

impl UpdateChecks {
    pub(super) fn new(cx: &mut Context<Workspace>) -> Self {
        let delay = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(checks) = &mut ws.update_checks {
                    checks.show_spinner = true;
                    App::notify(cx, ws.settings.entity_id());
                    cx.notify();
                }
            });
        });
        Self {
            total: 0,
            done: 0,
            show_spinner: false,
            failed: false,
            cancelled: false,
            _delay: delay,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathSource {
    Auto,
    Saved,
    Environment,
}

/// Keep the resolved path and any invalid override from the same scan.
/// A tool row can be redrawn on every frame of a disclosure or hover.
pub(crate) struct ToolComponent {
    pub kind: ToolKind,
    pub path: Option<PathBuf>,
    pub source: PathSource,
    pub invalid: bool,
}

impl ToolComponent {
    fn scan(kind: ToolKind, tools: &[ToolInstallation]) -> Self {
        let detected = tools.iter().find(|t| t.kind == kind);
        let (source, path) = if let Some(path) = kind.environment_path() {
            (PathSource::Environment, Some(path))
        } else if let Some(path) = insights_tools::saved_path(kind) {
            (PathSource::Saved, Some(path))
        } else {
            (PathSource::Auto, detected.map(|t| t.executable.clone()))
        };
        Self {
            kind,
            invalid: path.is_some() && detected.is_none(),
            path,
            source,
        }
    }
}

pub(crate) struct ToolRow {
    pub status: DownloadStatus,
    pub latest: Option<String>,
    pub running: Option<(ToolAction, CancelToken)>,
    pub progress: Option<InstallProgress>,
    pub error: Option<(ToolAction, String)>,
    pub components: Vec<ToolComponent>,
}

impl ToolRow {
    pub fn activity(&self) -> Option<String> {
        let (action, _) = self.running.as_ref()?;
        Some(match (action, self.progress) {
            (ToolAction::Check, _) => t!("ui.settings.checking").into(),
            (ToolAction::Manage(_, Action::Uninstall), _) => t!("ui.settings.uninstalling").into(),
            (ToolAction::Manage(_, Action::Terminal(_)), _) => t!("ui.settings.applying").into(),
            (_, Some(InstallProgress::Downloading(percent))) => format!("{percent}%"),
            (_, Some(InstallProgress::Verifying)) => t!("ui.settings.verifying").into(),
            (_, Some(InstallProgress::Installing)) => t!("ui.settings.installing").into(),
            (_, None) => t!("ui.settings.preparing").into(),
        })
    }

    pub fn scan(tools: &[ToolInstallation]) -> Vec<Self> {
        downloads::scan()
            .into_iter()
            .map(|status| Self {
                components: status
                    .package
                    .components
                    .iter()
                    .map(|&kind| ToolComponent::scan(kind, tools))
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
        // The platform catalog is stable. Preserve in-flight jobs and any
        // explicit update checks when local paths change.
        for (old, mut new) in self
            .downloads
            .iter_mut()
            .zip(ToolRow::scan(&self.bridge_tools))
        {
            debug_assert_eq!(old.status.package, new.status.package);
            // A copied admin command may have completed outside the application.
            if let Some((ToolAction::Manage(scope, _), _)) = &old.error
                && old.status.instances.iter().find(|i| i.scope == *scope)
                    != new.status.instances.iter().find(|i| i.scope == *scope)
            {
                old.error = None;
            }
            std::mem::swap(&mut old.status, &mut new.status);
            std::mem::swap(&mut old.components, &mut new.components);
        }
        self.status_message = Some(t!("ui.workspace.tool_scan_complete").into());
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        App::notify(cx, self.settings.entity_id());
        cx.notify();
        if self
            .bridge_tools
            .iter()
            .any(|tool| tool.kind == ToolKind::TraceProcessor)
            && !self.pending_tp_retries.is_empty()
        {
            self.retry_loads(cx);
        }
    }

    pub(crate) fn update_candidates(
        &self,
        editing: Option<usize>,
    ) -> impl Iterator<Item = Package> {
        self.downloads
            .iter()
            .enumerate()
            .filter_map(move |(index, row)| {
                let package = row.status.package;
                (editing != Some(index)
                    && row.running.is_none()
                    && package.downloadable()
                    && package.update_checkable())
                .then_some(package)
            })
    }

    pub(crate) fn check_updates(&mut self, editing: Option<usize>, cx: &mut Context<Self>) {
        if self.update_checks.is_some() {
            for row in &self.downloads {
                if let Some((ToolAction::Check, token)) = &row.running {
                    token.cancel();
                }
            }
            return;
        }
        for package in self.update_candidates(editing).collect::<Vec<_>>() {
            self.manage_tool(package, ToolAction::Check, cx);
        }
    }

    pub(crate) fn manage_tool(
        &mut self,
        package: Package,
        action: ToolAction,
        cx: &mut Context<Self>,
    ) {
        if self.storage.changing == Some(insights_tools::storage::Location::UserTools)
            && matches!(action, ToolAction::Manage(..))
        {
            self.status_message = Some(t!("ui.settings.storage_busy").into());
            cx.notify();
            return;
        }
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
        match action {
            ToolAction::Check => {
                self.update_checks
                    .get_or_insert_with(|| UpdateChecks::new(cx))
                    .total += 1;
            }
            ToolAction::Manage(scope, Action::Uninstall | Action::Terminal(_))
                if !row.status.instances.iter().any(|i| i.scope == scope) =>
            {
                return;
            }
            _ => {}
        }
        let token = CancelToken::new();
        row.running = Some((action, token.clone()));
        row.error = None;
        let name = package.name;
        self.status_message = None;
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
                            cx.notify();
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
                let mut message = match result {
                    Ok(Some(version)) => {
                        row.latest = Some(version);
                        t!("ui.settings.checked").to_owned()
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
                if action == ToolAction::Check
                    && let Some(checks) = &mut ws.update_checks
                {
                    checks.done += 1;
                    checks.failed |= row.error.is_some();
                    checks.cancelled |= cancelled;
                    if checks.done == checks.total {
                        if checks.failed {
                            message = t!("ui.settings.check_failed").into();
                        } else if checks.cancelled {
                            message = t!("ui.settings.cancelled").into();
                        }
                        ws.update_checks = None;
                    }
                }
                if action != ToolAction::Check || ws.update_checks.is_none() {
                    ws.status_message = Some(message);
                }
                App::notify(cx, ws.settings.entity_id());
                cx.notify();
            });
        })
        .detach();
    }
}
