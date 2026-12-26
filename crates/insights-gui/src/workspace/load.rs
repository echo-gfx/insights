//! A capture and all its derived data always change sides as one unit.
use insights_i18n::{t, tf};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::{AppPage, GPU_BUBBLE_THRESHOLD_NS, Workspace};
#[cfg(test)]
use crate::session::load_synthetic_demo;
use crate::session::{FrameSummaryStats, LoadedSession, load_session_with_options};
use gpui_kit::{App, Context, Task, Window};
use insights_ingest::manifest::LinkedAsset;
use insights_model::{SourceFormat, TraceSession, TrackId};
use insights_query::{
    GpuBubble, GpuBubbleReport, MarkerSummary, detect_gpu_bubbles, summarize_markers,
};
use insights_tools::{ToolKind, downloads::Package, process::CancelToken};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolAction {
    Download,
    #[cfg(windows)]
    SystemPath(bool),
}

/// Owned in-flight load for one workspace slot (single-flight per side).
///
/// Dropping an unfinished `ActiveLoad` (when superseded, cancelled, or when the
/// workspace closes) immediately signals its [`CancelToken`] to terminate any
/// underlying replay/converter process tree and drops the UI completion task.
pub(crate) struct ActiveLoad {
    pub(crate) label: String,
    pub(crate) cancel: CancelToken,
    finished: bool,
    _task: Task<()>,
}

impl ActiveLoad {
    fn finish(mut self) {
        self.finished = true;
    }

    #[cfg(test)]
    pub(super) fn for_test(label: &str, cancel: CancelToken, cx: &Context<Workspace>) -> Self {
        Self {
            label: label.to_owned(),
            cancel,
            finished: false,
            _task: cx.spawn(async move |_, _| {}),
        }
    }
}

impl Drop for ActiveLoad {
    fn drop(&mut self) {
        if !self.finished {
            self.cancel.cancel();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LoadTarget {
    Primary,
    Comparison,
    CompareBase,
    #[cfg(test)]
    Demo(usize, usize),
}

/// Gaps do not overlap within a pass lane. Across queues they can nest, so
/// the global chronological report cannot be binary-searched on end times.
pub(crate) struct GpuGaps {
    pub report: GpuBubbleReport,
    by_lane: HashMap<(TrackId, u16), Vec<usize>>,
}

impl GpuGaps {
    fn new(report: GpuBubbleReport) -> Self {
        let mut by_lane = HashMap::<_, Vec<_>>::new();
        for (i, gap) in report.bubbles.iter().enumerate() {
            by_lane
                .entry((gap.track_id, gap.depth))
                .or_default()
                .push(i);
        }
        Self { report, by_lane }
    }

    pub(crate) fn in_range(
        &self,
        track: TrackId,
        depth: u16,
        lo: u64,
        hi: u64,
    ) -> impl Iterator<Item = &GpuBubble> {
        let lane = self
            .by_lane
            .get(&(track, depth))
            .map_or(&[][..], Vec::as_slice);
        let gaps = &self.report.bubbles;
        let start = lane.partition_point(|&i| gaps[i].end_ns <= lo);
        lane[start..]
            .iter()
            .map(|&i| &gaps[i])
            .take_while(move |g| lo < hi && g.start_ns < hi)
    }
}

pub(crate) struct SessionSlot {
    pub session: Arc<TraceSession>,
    pub session_path: Option<PathBuf>,
    pub primary: Option<LinkedAsset>,
    pub manifest: Option<PathBuf>,
    pub linked_assets: Arc<Vec<LinkedAsset>>,
    pub resolutions: Arc<Vec<Option<insights_ingest::binding::Resolution>>>,
    pub markers: Arc<Vec<MarkerSummary>>,
    pub frame_stats: Arc<FrameSummaryStats>,
    pub gpu_bubbles: Arc<GpuGaps>,
    pub color_indices: Arc<Vec<u8>>,
}

impl SessionSlot {
    pub(super) fn new(loaded: LoadedSession, session_path: Option<PathBuf>) -> Self {
        let LoadedSession {
            session,
            primary,
            manifest,
            linked_assets,
        } = loaded;
        let mut markers = summarize_markers(&session);
        markers.sort_by_key(|marker| std::cmp::Reverse(marker.inclusive_time_ns));
        let color_indices = (0..session.strings.len())
            .map(|id| {
                crate::palette::name_color_index(session.strings.get(id as u32).unwrap_or_default())
            })
            .collect();
        Self {
            resolutions: Arc::new(
                linked_assets
                    .iter()
                    .map(|a| {
                        a.binding
                            .as_ref()
                            .map(|b| insights_ingest::binding::resolve(&session, b))
                    })
                    .collect(),
            ),
            markers: Arc::new(markers),
            frame_stats: Arc::new(FrameSummaryStats::from_session(&session)),
            gpu_bubbles: Arc::new(GpuGaps::new(detect_gpu_bubbles(
                &session,
                None,
                GPU_BUBBLE_THRESHOLD_NS,
            ))),
            session,
            session_path,
            primary,
            manifest,
            linked_assets,
            color_indices: Arc::new(color_indices),
        }
    }
    pub(crate) fn label(&self) -> String {
        self.session_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| crate::session::format_source(self.session.source_format).to_owned())
    }
}

impl Workspace {
    pub(crate) fn slot(&self, side: Option<usize>) -> &SessionSlot {
        if side == Some(1) {
            self.comparison.as_ref().unwrap_or(&self.base)
        } else {
            &self.base
        }
    }

    pub(crate) fn open_trace(
        &mut self,
        comparison: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.spawn_trace_load(
            if comparison {
                LoadTarget::Comparison
            } else {
                LoadTarget::Primary
            },
            cx,
        );
    }
    pub(crate) fn open_compare_base(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.spawn_trace_load(LoadTarget::CompareBase, cx);
    }
    pub(crate) fn load_path(&mut self, path: PathBuf, comparison: bool, cx: &mut Context<Self>) {
        let target = if comparison {
            LoadTarget::Comparison
        } else {
            LoadTarget::Primary
        };
        self.start_load(target, Some(path), false, cx);
    }
    pub(crate) fn reload_without_cache(&mut self, side: Option<usize>, cx: &mut Context<Self>) {
        let Some(path) = self.slot(side).session_path.clone() else {
            return;
        };
        let target = if side == Some(1) {
            LoadTarget::Comparison
        } else if self.page == AppPage::Compare {
            LoadTarget::CompareBase
        } else {
            LoadTarget::Primary
        };
        self.start_load(target, Some(path), true, cx);
    }
    #[cfg(test)]
    pub(super) fn load_demo(&mut self, slices: usize, frames: usize, cx: &mut Context<Self>) {
        self.start_load(LoadTarget::Demo(slices, frames), None, false, cx);
    }
    fn spawn_trace_load(&mut self, target: LoadTarget, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .add_filter(
                    t!("ui.load.trace_or_manifest"),
                    insights_ingest::SUPPORTED_TRACE_EXTENSIONS,
                )
                .pick_file()
                .await;
            if let Some(handle) = picked {
                let _ = this.update(cx, |ws, cx| {
                    ws.start_load(target, Some(handle.path().to_owned()), false, cx)
                });
            }
        })
        .detach();
    }
    pub(super) fn active_load(&self) -> Option<(usize, &str)> {
        self.active_loads
            .iter()
            .enumerate()
            .find_map(|(side, load)| load.as_ref().map(|active| (side, active.label.as_str())))
    }

    /// Whether any session load, trace-processor download or comparison work is
    /// in flight. Pair work counts only while the Compare page is on screen,
    /// matching what the status bar reports.
    pub(super) fn is_busy(&self) -> bool {
        self.active_load().is_some()
            || self.tool_action.is_some()
            || (self.page == AppPage::Compare && (self.pair.loading || self.pair.locating))
    }

    pub(crate) fn cancel_load(&mut self, side: usize, cx: &mut Context<Self>) {
        if side < self.active_loads.len() && self.active_loads[side].take().is_some() {
            self.load_generation[side] += 1;
            self.status_message = Some(t!("ui.load.cancelled").into());
            cx.notify();
        }
    }

    fn start_load(
        &mut self,
        target: LoadTarget,
        path: Option<PathBuf>,
        no_cache: bool,
        cx: &mut Context<Self>,
    ) {
        let side = usize::from(target == LoadTarget::Comparison);
        self.load_generation[side] += 1;
        let ticket = self.load_generation[side];
        // Dropping the previous slot cancels its underlying subprocess tree immediately.
        self.active_loads[side] = None;
        self.status_message = None;
        self.pending_tp_retry = None;
        let retry_path = path.clone();
        let label = path.as_ref().map_or_else(
            || t!("ui.load.generating_demo").to_owned(),
            |p| {
                let is_rdc = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("rdc"));
                if is_rdc {
                    tf!("ui.load.replaying_rdc", v = p.display())
                } else {
                    tf!("ui.load.loading", v = p.display())
                }
            },
        );
        let cancel = CancelToken::new();
        let options = insights_ingest::OpenOptions {
            no_cache,
            cancel: Some(cancel.clone()),
        };
        let bg_task = cx.background_executor().spawn(async move {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let loaded = match target {
                    #[cfg(test)]
                    LoadTarget::Demo(slices, frames) => load_synthetic_demo(slices, frames)?,
                    _ => load_session_with_options(path.as_deref(), options)?,
                };
                Ok::<_, anyhow::Error>(SessionSlot::new(loaded, path))
            }));
            match outcome {
                Ok(result) => result,
                Err(payload) => {
                    let detail = payload
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_owned())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "unexpected internal error".to_owned());
                    Err(anyhow::anyhow!("trace loader panicked: {detail}"))
                }
            }
        });
        let ui_task = cx.spawn(async move |this, cx| {
            let result = bg_task.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.load_generation[side] != ticket {
                    return;
                }
                if let Some(active) = ws.active_loads[side].take() {
                    active.finish();
                }
                let slot = match result {
                    Ok(slot) => slot,
                    Err(err) if insights_ingest::is_cancelled(&err) => {
                        ws.status_message = Some(t!("ui.load.cancelled").into());
                        cx.notify();
                        return;
                    }
                    Err(err) => {
                        if insights_ingest::perfetto::is_missing_trace_processor(&err) {
                            ws.pending_tp_retry = retry_path.clone().map(|p| (target, p, no_cache));
                            ws.status_message = Some(tf!(
                                "ui.load.trace_processor_not_installed",
                                version = insights_tools::trace_processor::TRACE_PROCESSOR_VERSION
                            ));
                        } else {
                            ws.status_message = Some(tf!(
                                "ui.load.could_not_load_trace",
                                err = format!("{:#}", err)
                            ));
                        }
                        cx.notify();
                        return;
                    }
                };
                let rdc_fallback_warning = (slot.session.source_format == SourceFormat::RenderDoc
                    && slot.session.tracks.is_empty())
                .then(|| slot.session.warnings.first().cloned())
                .flatten();
                if let Some(path) = slot.session_path.clone() {
                    let path = std::path::absolute(&path).unwrap_or(path);
                    ws.update_preferences(|prefs| prefs.record_recent_file(path), cx);
                }
                ws.evidence.reset();
                ws.cache_stats = insights_tools::cache::decode_cache_stats();
                if target == LoadTarget::Comparison {
                    ws.comparison = Some(slot);
                    ws.recompute_search_matches(cx);
                    App::notify(cx, ws.settings.entity_id());
                } else {
                    ws.base = slot;
                    ws.has_loaded_session = true;
                    ws.reset_primary(cx);
                }
                let open_single = match target {
                    LoadTarget::Primary => true,
                    #[cfg(test)]
                    LoadTarget::Demo(..) => true,
                    _ => false,
                };
                ws.page = if open_single && ws.comparison.is_none() && ws.active_loads[1].is_none()
                {
                    AppPage::Workspace
                } else {
                    AppPage::Compare
                };
                ws.reset_comparison(cx);
                if let Some(warning) = rdc_fallback_warning {
                    ws.status_message = Some(warning);
                    cx.notify();
                }
            });
        });
        self.active_loads[side] = Some(ActiveLoad {
            label,
            cancel,
            finished: false,
            _task: ui_task,
        });
        cx.notify();
    }
    pub(super) fn reset_primary(&mut self, cx: &mut Context<Self>) {
        self.selection = None;
        self.selected_slice = None;
        self.active_time_range = None;
        self.scoped_markers = None;
        self.focus_generation += 1;
        self.panels
            .timeline
            .update(cx, |panel, cx| panel.sync_session(&self.base.session, cx));
        self.cache_stats = insights_tools::cache::decode_cache_stats();
        self.recompute_search_matches(cx);
        self.panels.notify_all(cx);
        App::notify(cx, self.settings.entity_id());
    }
    pub(crate) fn swap_comparison(&mut self, cx: &mut Context<Self>) {
        let Some(head) = self.comparison.as_mut() else {
            return;
        };
        if !self.has_loaded_session {
            return;
        }
        self.evidence.reset();
        std::mem::swap(&mut self.base, head);
        self.load_generation.iter_mut().for_each(|v| *v += 1);
        self.active_loads = [None, None];
        self.reset_primary(cx);
        self.swap_pair(cx);
        self.status_message = Some(t!("ui.load.swapped_base_and_head").into());
    }
    pub(crate) fn manage_tool(
        &mut self,
        package: Package,
        action: ToolAction,
        cx: &mut Context<Self>,
    ) {
        if self.tool_action.is_some() {
            return;
        }
        let kind = package.kind;
        let name = kind.display_name();
        self.tool_action = Some((kind, action));
        self.status_message = Some(match action {
            ToolAction::Download => tf!(
                "ui.load.downloading_tool",
                name = name,
                version = package.version
            ),
            #[cfg(windows)]
            ToolAction::SystemPath(_) => tf!("ui.load.updating_path", name = name),
        });
        App::notify(cx, self.settings.entity_id());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            match action {
                ToolAction::Download => package.download().map(Some),
                #[cfg(windows)]
                ToolAction::SystemPath(enable) => package.set_system_path(enable).map(|_| None),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |ws, cx| {
                ws.tool_action = None;
                ws.rescan_bridge_tools(cx);
                ws.status_message = Some(match result {
                    Ok(Some(dir)) => {
                        if kind == ToolKind::TraceProcessor
                            && let Some((target, path, no_cache)) = ws.pending_tp_retry.take()
                        {
                            ws.start_load(target, Some(path), no_cache, cx);
                            return;
                        }
                        tf!("ui.load.downloaded_tool", name = name, path = dir.display())
                    }
                    Ok(None) => tf!("ui.load.updated_path", name = name),
                    Err(err) => tf!("ui.load.tool_action_failed", name = name, err = err),
                });
            });
        })
        .detach();
    }
}

impl Workspace {
    pub(crate) fn save_capture_directory(&mut self, dir: &std::path::Path, cx: &mut Context<Self>) {
        self.status_message = Some(match insights_ingest::manifest::save_directory(dir, None) {
            Ok(file) => tf!("ui.load.saved", v = file.display()),
            Err(e) => tf!("ui.load.could_not_save_manifest", e = e),
        });
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_queue_gaps_are_visible_on_their_own_lane_only() {
        let gap = |track_id, start_ns, end_ns| GpuBubble {
            track_id,
            depth: 1,
            start_ns,
            end_ns,
            duration_ns: end_ns - start_ns,
            track_name: String::new(),
            prev_slice_name: String::new(),
            next_slice_name: String::new(),
        };
        let gaps = GpuGaps::new(GpuBubbleReport {
            bubbles: vec![gap(4, 5, 100), gap(7, 10, 20), gap(7, 25, 30)],
            ..Default::default()
        });
        assert_eq!(gaps.in_range(4, 1, 40, 60).next().unwrap().duration_ns, 95);
        assert_eq!(gaps.in_range(7, 1, 15, 26).count(), 2);
        assert_eq!(gaps.in_range(7, 1, 20, 25).count(), 0);
        assert_eq!(gaps.in_range(4, 0, 40, 60).count(), 0);
        assert_eq!(gaps.in_range(4, 1, 40, 40).count(), 0);
    }
}
