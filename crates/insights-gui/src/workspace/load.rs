//! A capture and all its derived data always change sides as one unit.
use insights_i18n::{t, tf};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use super::{AppPage, GPU_BUBBLE_THRESHOLD_NS, SourceId, Workspace};
use crate::AdditionalSource;
#[cfg(test)]
use crate::session::load_synthetic_demo;
use crate::session::{FrameSummaryStats, LoadedSession, load_session_with_options};
use gpui_kit::{App, Context, Task, Window};
use insights_ingest::manifest::{LinkedAsset, ManifestAssetKind};
use insights_model::{TraceSession, TrackId};
use insights_query::{GpuBubble, GpuBubbleReport, SessionAnalysis, detect_gpu_bubbles};
use insights_tools::process::CancelToken;

/// Owned in-flight load for one workspace slot (single-flight per side).
///
/// Dropping an unfinished `ActiveLoad` (when superseded, cancelled, or when the
/// workspace closes) immediately signals its [`CancelToken`] to terminate any
/// underlying replay/converter process tree and drops the UI completion task.
pub(crate) struct ActiveLoad {
    pub(crate) label: String,
    pub(crate) cancel: CancelToken,
    request: Option<LoadRequest>,
    _task: Task<()>,
}

impl ActiveLoad {
    pub(super) fn finish(mut self) -> LoadRequest {
        self.request.take().expect("in-flight request")
    }

    #[cfg(test)]
    pub(super) fn for_test(label: &str, cancel: CancelToken, cx: &Context<Workspace>) -> Self {
        Self {
            label: label.to_owned(),
            cancel,
            request: Some(LoadRequest::new(LoadTarget::Primary, None, false)),
            _task: cx.spawn(async move |_, _| {}),
        }
    }
}

impl Drop for ActiveLoad {
    fn drop(&mut self) {
        if self.request.is_some() {
            self.cancel.cancel();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LoadTarget {
    Primary,
    Comparison,
    CompareBase,
    Source {
        replace: Option<SourceId>,
        offset_ns: Option<i64>,
    },
    #[cfg(test)]
    Demo(usize, usize),
}

const BASE_LOAD: usize = 0;
const HEAD_LOAD: usize = 1;
pub(super) const SOURCE_LOAD: usize = 2;
pub(super) const LOAD_COUNT: usize = 3;

/// Preserve the entire request across trace-processor installation. Sources
/// supplied at startup belong only to the primary that requested them.
pub(super) struct LoadRequest {
    pub(super) target: LoadTarget,
    pub(super) path: Option<PathBuf>,
    pub(super) no_cache: bool,
    additional: Vec<AdditionalSource>,
    asset: Option<LinkedAsset>,
}

impl LoadRequest {
    pub(super) fn new(target: LoadTarget, path: Option<PathBuf>, no_cache: bool) -> Self {
        Self {
            target,
            path,
            no_cache,
            additional: Vec::new(),
            asset: None,
        }
    }

    fn slot(&self) -> usize {
        match self.target {
            LoadTarget::Comparison => HEAD_LOAD,
            LoadTarget::Source { .. } => SOURCE_LOAD,
            _ => BASE_LOAD,
        }
    }

    fn reloads(&self, id: SourceId) -> bool {
        matches!(self.target, LoadTarget::Source { replace: Some(key), .. } if id == key)
    }
}

pub(super) struct LoadFailure {
    pub(super) request: LoadRequest,
    pub(super) error: anyhow::Error,
}

impl LoadFailure {
    pub(super) fn reason(&self) -> String {
        match self
            .error
            .downcast_ref::<std::io::Error>()
            .map(|error| error.kind())
        {
            Some(std::io::ErrorKind::NotFound) => t!("ui.load.file_not_found").into(),
            Some(std::io::ErrorKind::PermissionDenied) => t!("ui.load.permission_denied").into(),
            _ => self.error.root_cause().to_string(),
        }
    }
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

#[derive(Clone)]
pub(crate) struct SessionSlot {
    pub session: Arc<TraceSession>,
    /// Only advancing streams should influence the automatic live viewport.
    pub(super) last_live_progress: Option<Instant>,
    pub session_path: Option<PathBuf>,
    pub primary: Option<LinkedAsset>,
    pub manifest: Option<PathBuf>,
    pub linked_assets: Arc<Vec<LinkedAsset>>,
    pub resolutions: Arc<Vec<Option<insights_ingest::binding::Resolution>>>,
    pub analysis: Arc<SessionAnalysis>,
    pub frame_stats: Arc<FrameSummaryStats>,
    pub gpu_bubbles: Arc<GpuGaps>,
    pub color_indices: Arc<Vec<u8>>,
}

struct SessionDerived {
    analysis: Arc<SessionAnalysis>,
    frame_stats: Arc<FrameSummaryStats>,
    gpu_bubbles: Arc<GpuGaps>,
    color_indices: Arc<Vec<u8>>,
}

impl SessionDerived {
    fn new(session: &TraceSession) -> Self {
        Self::with_analysis(session, Arc::new(SessionAnalysis::new(session, None)))
    }

    fn live(session: &Arc<TraceSession>) -> Self {
        // Crossing Tracy zones keep their true start for selection identity.
        // Charge only the retained part to the rolling summary.
        let range = (session.start_ns > 0).then_some((session.start_ns, session.end_ns));
        let analysis = SessionAnalysis::prepare_shared(session.clone(), range);
        Self::with_analysis(session, Arc::new(analysis))
    }

    fn with_analysis(session: &TraceSession, analysis: Arc<SessionAnalysis>) -> Self {
        Self {
            analysis,
            frame_stats: Arc::new(FrameSummaryStats::from_session(session)),
            gpu_bubbles: Arc::new(GpuGaps::new(detect_gpu_bubbles(
                session,
                None,
                GPU_BUBBLE_THRESHOLD_NS,
            ))),
            color_indices: Arc::new(
                (0..session.strings.len())
                    .map(|id| {
                        crate::palette::name_color_index(
                            session.strings.get(id as u32).unwrap_or_default(),
                        )
                    })
                    .collect(),
            ),
        }
    }
}

/// Derived live state prepared away from the UI thread before installation.
pub(crate) struct PreparedLiveSession {
    pub(crate) session: Arc<TraceSession>,
    derived: SessionDerived,
}

impl PreparedLiveSession {
    #[cfg(test)]
    pub(crate) fn new(session: TraceSession) -> Self {
        Self::from_shared(Arc::new(session))
    }

    pub(crate) fn from_shared(session: Arc<TraceSession>) -> Self {
        Self {
            derived: SessionDerived::live(&session),
            session,
        }
    }

    pub(crate) fn into_slot(self) -> SessionSlot {
        let SessionDerived {
            analysis,
            frame_stats,
            gpu_bubbles,
            color_indices,
        } = self.derived;
        SessionSlot {
            session: self.session,
            last_live_progress: Some(Instant::now()),
            session_path: None,
            primary: None,
            manifest: None,
            linked_assets: Arc::new(Vec::new()),
            resolutions: Arc::new(Vec::new()),
            analysis,
            frame_stats,
            gpu_bubbles,
            color_indices,
        }
    }
}

impl SessionSlot {
    #[cfg(test)]
    pub(crate) fn replace_live_session(&mut self, session: TraceSession) {
        self.install_prepared_live_session(PreparedLiveSession::new(session));
    }

    pub(crate) fn install_prepared_live_session(&mut self, prepared: PreparedLiveSession) {
        let mut next = prepared.into_slot();
        if next.session.end_ns == self.session.end_ns && self.last_live_progress.is_some() {
            next.last_live_progress = self.last_live_progress;
        }
        *self = next;
    }

    /// The status bar and file menu should agree with the selection Inspector.
    /// A JFR stack sample is a point, even when it shares a name with an event.
    pub(super) fn jfr_counts(&self) -> Option<(usize, usize)> {
        let s = &self.session;
        if s.source_format != insights_model::SourceFormat::Jfr {
            return None;
        }
        let (mut events, mut samples) = (0, 0);
        for track in &s.tracks {
            if s.is_sample_track(track) {
                samples += track.slice_count();
            } else {
                events += track.slice_count();
            }
        }
        Some((events, samples))
    }

    pub(super) fn viewer_warning(&self) -> Option<&str> {
        let session = &self.session;
        if session.tracks.is_empty() && session.counters.is_empty() && session.frames.is_empty() {
            session.warnings.first().map(|s| insights_i18n::tr(s))
        } else {
            None
        }
    }

    pub(super) fn new(loaded: LoadedSession, session_path: Option<PathBuf>) -> Self {
        let LoadedSession {
            session,
            primary,
            manifest,
            linked_assets,
        } = loaded;
        let derived = SessionDerived::new(&session);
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
            analysis: derived.analysis,
            frame_stats: derived.frame_stats,
            gpu_bubbles: derived.gpu_bubbles,
            session,
            last_live_progress: None,
            session_path,
            primary,
            manifest,
            linked_assets,
            color_indices: derived.color_indices,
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
        match side {
            Some(1) => self.comparison.as_ref().unwrap_or(&self.base),
            Some(_) => &self.base,
            None => self.active_slot(),
        }
    }

    pub(super) fn load_primary(
        &mut self,
        path: PathBuf,
        additional: Vec<AdditionalSource>,
        cx: &mut Context<Self>,
    ) {
        let mut request = LoadRequest::new(LoadTarget::Primary, Some(path), false);
        request.additional = additional;
        self.start_load(request, cx);
    }

    fn recording_dialog(&self) -> rfd::AsyncFileDialog {
        let dialog = rfd::AsyncFileDialog::new().add_filter(
            t!("ui.load.trace_or_manifest"),
            insights_ingest::SUPPORTED_TRACE_EXTENSIONS,
        );
        match self.prefs.recording_directory() {
            Some(path) => dialog.set_directory(path),
            None => dialog,
        }
    }

    fn remember_recording_directory(&mut self, file: &std::path::Path) {
        if let Some(dir) = file.parent()
            && self.prefs.last_open_dir.as_deref() != Some(dir)
        {
            self.prefs.last_open_dir = Some(dir.to_owned());
            self.persist_preferences();
        }
    }

    pub(super) fn open_sources(&mut self, cx: &mut Context<Self>) {
        let dialog = self.recording_dialog().set_title(t!("ui.sources.add"));
        cx.spawn(async move |this, cx| {
            if let Some(files) = dialog.pick_files().await {
                let _ = this.update(cx, |ws, cx| {
                    if let Some(file) = files.first() {
                        ws.remember_recording_directory(file.path());
                    }
                    let sources = files
                        .into_iter()
                        .map(|file| AdditionalSource {
                            path: file.path().to_owned(),
                            offset_ns: None,
                        })
                        .collect();
                    ws.add_sources(sources, cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn add_linked_asset(&mut self, asset: LinkedAsset, cx: &mut Context<Self>) {
        self.show_page(AppPage::Workspace, cx);
        let mut request = LoadRequest::new(
            LoadTarget::Source {
                replace: None,
                offset_ns: None,
            },
            Some(asset.path.clone()),
            false,
        );
        request.asset = Some(asset);
        self.enqueue_sources([request], cx);
    }

    pub(super) fn add_sources(
        &mut self,
        mut sources: Vec<AdditionalSource>,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() {
            return;
        }
        if let Some(primary) = self.active_loads[BASE_LOAD]
            .as_mut()
            .and_then(|load| load.request.as_mut())
            .filter(|req| req.target == LoadTarget::Primary)
        {
            primary.additional.extend(sources);
            return;
        }
        if !self.has_loaded_session {
            let primary = sources.remove(0);
            self.load_primary(primary.path, sources, cx);
            return;
        }
        self.show_page(AppPage::Workspace, cx);
        self.enqueue_sources(
            sources.into_iter().map(|source| {
                LoadRequest::new(
                    LoadTarget::Source {
                        replace: None,
                        offset_ns: source.offset_ns,
                    },
                    Some(source.path),
                    false,
                )
            }),
            cx,
        );
    }

    fn enqueue_sources(
        &mut self,
        requests: impl IntoIterator<Item = LoadRequest>,
        cx: &mut Context<Self>,
    ) {
        // Clear a previous failure when starting a fresh batch (including a
        // retry). Successful files in the same batch must not hide a failure.
        if self.active_loads[SOURCE_LOAD].is_none() {
            self.status_message = None;
        }
        self.sources.pending.extend(requests);
        self.start_next_source(cx);
        cx.notify();
    }

    // Serialize imports and reloads to keep selection order and bound peak
    // memory for recordings with large native decoders or JSON exports.
    fn start_next_source(&mut self, cx: &mut Context<Self>) {
        if self.active_loads[SOURCE_LOAD].is_none()
            && let Some(request) = self.sources.pending.pop_front()
        {
            self.start_load(request, cx);
        }
    }

    pub(super) fn forget_source_reload(&mut self, id: SourceId, cx: &mut Context<Self>) {
        self.sources.pending.retain(|r| !r.reloads(id));
        self.pending_tp_retries.retain(|r| !r.reloads(id));
        if self.active_loads[SOURCE_LOAD]
            .as_ref()
            .and_then(|load| load.request.as_ref())
            .is_some_and(|r| r.reloads(id))
        {
            self.active_loads[SOURCE_LOAD] = None;
            self.load_generation[SOURCE_LOAD] += 1;
            self.start_next_source(cx);
        }
    }

    pub(super) fn clear_source_loads(&mut self) {
        self.active_loads[SOURCE_LOAD] = None;
        self.load_generation[SOURCE_LOAD] += 1;
        self.sources.pending.clear();
        self.pending_tp_retries.retain(|r| r.slot() != SOURCE_LOAD);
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
        self.start_load(LoadRequest::new(target, Some(path), false), cx);
    }
    pub(crate) fn reload_without_cache(&mut self, side: Option<usize>, cx: &mut Context<Self>) {
        let slot = self.slot(side);
        let Some(path) = slot.session_path.clone() else {
            return;
        };
        let target = match side {
            Some(1) => LoadTarget::Comparison,
            Some(_) => LoadTarget::CompareBase,
            None if self.sources.active != SourceId::PRIMARY => LoadTarget::Source {
                replace: Some(self.sources.active),
                offset_ns: None,
            },
            None if self.has_sources() || self.retained_primary() => LoadTarget::Source {
                replace: Some(SourceId::PRIMARY),
                offset_ns: None,
            },
            None => LoadTarget::Primary,
        };
        let mut request = LoadRequest::new(target, Some(path), true);
        if request.slot() == SOURCE_LOAD {
            // Only a linked recording needs import options beyond its filename.
            if slot.manifest.is_none()
                && let Some(asset) = &slot.primary
                && (asset.kind != ManifestAssetKind::from_path(&asset.path)
                    || asset.columns != Default::default()
                    || asset.label.is_some())
            {
                request.asset = Some(asset.clone());
            }
            self.enqueue_sources([request], cx);
        } else {
            self.start_load(request, cx);
        }
    }
    #[cfg(test)]
    pub(super) fn load_demo(&mut self, slices: usize, frames: usize, cx: &mut Context<Self>) {
        self.start_load(
            LoadRequest::new(LoadTarget::Demo(slices, frames), None, false),
            cx,
        );
    }
    pub(super) fn spawn_trace_load(&mut self, target: LoadTarget, cx: &mut Context<Self>) {
        let dialog = self.recording_dialog();
        cx.spawn(async move |this, cx| {
            if let Some(handle) = dialog.pick_file().await {
                let _ = this.update(cx, |ws, cx| {
                    ws.remember_recording_directory(handle.path());
                    ws.start_load(
                        LoadRequest::new(target, Some(handle.path().to_owned()), false),
                        cx,
                    )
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

    pub(crate) fn cancel_load(&mut self, side: usize, cx: &mut Context<Self>) {
        if self.active_loads.get(side).is_none_or(Option::is_none) {
            return;
        }
        if side == SOURCE_LOAD {
            self.clear_source_loads();
        } else {
            self.active_loads[side] = None;
            self.load_generation[side] += 1;
        }
        self.status_message = Some(t!("ui.load.cancelled").into());
        cx.notify();
    }

    pub(super) fn start_load(&mut self, request: LoadRequest, cx: &mut Context<Self>) {
        let side = request.slot();
        let path = request.path.clone();
        let target = request.target;
        self.load_generation[side] += 1;
        let ticket = self.load_generation[side];
        // Superseding one side must not invalidate a retry on another side.
        self.active_loads[side] = None;
        if side != SOURCE_LOAD {
            self.load_failures[side] = None;
            self.status_message = None;
            self.pending_tp_retries.retain(|r| r.slot() != side);
        }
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
            no_cache: request.no_cache,
            cancel: Some(cancel.clone()),
        };
        let asset = request.asset.clone();
        let bg_task = cx.background_executor().spawn(async move {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let loaded = match target {
                    #[cfg(test)]
                    LoadTarget::Demo(slices, frames) => load_synthetic_demo(slices, frames)?,
                    _ => load_session_with_options(path.as_deref(), asset, options)?,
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
                let Some(load) = ws.active_loads[side].take() else {
                    return;
                };
                ws.finish_load(load.finish(), result, cx);
                if side == SOURCE_LOAD {
                    ws.start_next_source(cx);
                }
            });
        });
        self.active_loads[side] = Some(ActiveLoad {
            label,
            cancel,
            request: Some(request),
            _task: ui_task,
        });
        cx.notify();
    }

    pub(super) fn finish_load(
        &mut self,
        request: LoadRequest,
        result: anyhow::Result<SessionSlot>,
        cx: &mut Context<Self>,
    ) {
        let slot = match result {
            Ok(slot) => slot,
            Err(err) => {
                let message = if insights_ingest::is_cancelled(&err) {
                    t!("ui.load.cancelled").to_owned()
                } else if err.is::<insights_ingest::jfr::NoSupportedEvents>() {
                    let name = request
                        .path
                        .as_deref()
                        .and_then(|path| path.file_name())
                        .unwrap_or_default()
                        .to_string_lossy();
                    tf!("ui.load.no_jfr_events", name = name)
                } else if insights_ingest::perfetto::is_missing_trace_processor(&err) {
                    self.pending_tp_retries.push(request);
                    t!("ui.load.trace_processor_not_installed").to_owned()
                } else if request.slot() != SOURCE_LOAD && request.path.is_some() {
                    // A retry must retain the primary's dependent sources, including their offsets.
                    // Additional recordings use their own queue and continue after an error.
                    let side = request.slot();
                    self.load_failures[side] = Some(LoadFailure {
                        request,
                        error: err,
                    });
                    cx.notify();
                    return;
                } else {
                    tf!("ui.load.could_not_load_trace", err = format!("{err:#}"))
                };
                self.status_message = Some(message);
                cx.notify();
                return;
            }
        };
        if let Some(path) = slot.session_path.clone() {
            let path = std::path::absolute(&path).unwrap_or(path);
            self.prefs.record_recent_file(path);
            self.persist_preferences();
        }
        self.refresh_storage(cx);
        let target = request.target;
        if let LoadTarget::Source { replace, offset_ns } = target {
            self.install_source(slot, offset_ns, replace, cx);
        } else {
            self.evidence.reset();
            if target == LoadTarget::Comparison {
                if self.live.is_some() {
                    self.sources
                        .retained_primary
                        .get_or_insert_with(|| self.base.clone());
                }
                self.comparison = Some(slot);
                self.recompute_search_matches(cx);
                App::notify(cx, self.settings.entity_id());
            } else {
                let retain = target == LoadTarget::CompareBase && self.retain_primary();
                if !retain {
                    self.clear_live();
                }
                self.base = slot;
                self.has_loaded_session = true;
                if retain {
                    self.recompute_search_matches(cx);
                } else {
                    self.reset_primary(cx);
                }
            }
            let open_single = match target {
                LoadTarget::Primary => true,
                #[cfg(test)]
                LoadTarget::Demo(..) => true,
                _ => false,
            };
            let page = if open_single
                && self.comparison.is_none()
                && self.active_loads[HEAD_LOAD].is_none()
            {
                AppPage::Workspace
            } else {
                AppPage::Compare
            };
            self.show_page(page, cx);
            self.reset_comparison(cx);
            self.add_sources(request.additional, cx);
        }
    }

    // Called after an explicit download. Replay only retries that are still
    // live, since a user can replace or remove a recording mid-download.
    pub(super) fn retry_loads(&mut self, cx: &mut Context<Self>) {
        self.status_message = None;
        for request in std::mem::take(&mut self.pending_tp_retries) {
            if request.slot() == SOURCE_LOAD {
                self.sources.pending.push_back(request);
            } else {
                self.start_load(request, cx);
            }
        }
        self.start_next_source(cx);
    }

    pub(super) fn reset_primary(&mut self, cx: &mut Context<Self>) {
        self.reset_sources();
        self.selection = None;
        self.selected_slice = None;
        self.active_time_range = None;
        self.scoped_analysis = None;
        self.focus_generation += 1;
        self.panels
            .timeline
            .update(cx, |panel, cx| panel.sync_session(&self.base.session, cx));
        self.refresh_storage(cx);
        self.recompute_search_matches(cx);
        self.panels.notify_all(cx);
        App::notify(cx, self.settings.entity_id());
    }
    pub(crate) fn swap_comparison(&mut self, cx: &mut Context<Self>) {
        if !self.has_loaded_session || self.comparison.is_none() {
            return;
        }
        let retain = self.retain_primary();
        self.evidence.reset();
        std::mem::swap(&mut self.base, self.comparison.as_mut().unwrap());
        self.pending_tp_retries.retain(|r| r.slot() == SOURCE_LOAD);
        for side in [BASE_LOAD, HEAD_LOAD] {
            self.load_generation[side] += 1;
            self.active_loads[side] = None;
            self.load_failures[side] = None;
        }
        self.swap_pair(cx);
        if retain {
            self.recompute_search_matches(cx);
        } else {
            self.reset_primary(cx);
        }
        self.status_message = Some(t!("ui.load.swapped_base_and_head").into());
    }
}

impl Workspace {
    pub(crate) fn save_capture_directory(&mut self, side: Option<usize>, cx: &mut Context<Self>) {
        let slot = self.slot(side);
        let Some(dir) = slot.session_path.as_deref() else {
            return;
        };
        let Some(name) = slot.primary.as_ref().and_then(|a| a.path.file_name()) else {
            return;
        };
        self.status_message = Some(
            match insights_ingest::manifest::save_directory(dir, Some(name.as_ref())) {
                Ok(file) => tf!("ui.load.saved", v = file.display()),
                Err(e) => tf!("ui.load.could_not_save_manifest", e = e),
            },
        );
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_replacement_refreshes_session_derived_statistics() {
        let mut initial = TraceSession::empty();
        initial.source_format = insights_model::SourceFormat::Jfr;
        let mut slot = SessionSlot::new(
            LoadedSession::from_session(initial),
            Some("old-recording.jfr".into()),
        );
        let mut live = TraceSession::empty();
        live.source_format = insights_model::SourceFormat::Jfr;
        live.end_ns = 20_000_000;
        live.frames.push(insights_model::FrameRecord {
            frame_number: 1,
            start_ns: 0,
            end_ns: 20_000_000,
        });

        slot.replace_live_session(live);

        assert_eq!(slot.frame_stats.frame_count, 1);
        assert_eq!(slot.frame_stats.avg_ns, 20_000_000.);
        assert!(slot.session_path.is_none());
        assert_eq!(
            slot.session.source_format,
            insights_model::SourceFormat::Jfr
        );
    }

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
