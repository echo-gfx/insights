//! Live analyzer lifecycle and rolling-session dispatch.
use super::load::PreparedLiveSession;
use super::{AppPage, SearchMatches, SourceId, Workspace};
use gpui_kit::{Context, Task};
use insights_i18n::{t, tf};
use insights_ingest::live::{
    LIVE_SOURCE_WINDOW_BUDGET_BYTES, LiveMessage, LiveSessionWindow, LiveSource, LiveState,
    spawn_jfr_stream, spawn_tracy_stream,
};
use insights_model::TraceSession;
use insights_tools::process::{CancelToken, ProcessTreeGuard};
use std::fs::File;
use std::io::BufWriter;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::LiveConfig;

struct LaunchedTarget {
    child: Child,
    process_tree: ProcessTreeGuard,
}

impl LaunchedTarget {
    // A target can exit while the window remains open, even after the user
    // stops both analyzers. Reap it independently of incoming snapshots.
    fn watch(mut self, cx: &Context<Workspace>) -> Task<()> {
        cx.spawn(async move |_, cx| {
            while matches!(self.child.try_wait(), Ok(None)) {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
            }
        })
    }
}

impl Drop for LaunchedTarget {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            self.process_tree.terminate(&mut self.child);
            let _ = self.child.wait();
        }
    }
}

const LIVE_SEARCH_THROTTLE: Duration = Duration::from_millis(750);

pub(super) struct LiveRuntime {
    generation: u64,
    statuses: [Option<LiveStatus>; 2],
    startup_error: Option<String>,
    primary_source: LiveSource,
    jfr_source: Option<SourceId>,
    cancel: Vec<CancelToken>,
    _target: Option<Task<()>>,
    pub(super) active: bool,
    complete: bool,
    user_stopped: bool,
    preparing: [bool; 2],
    pending_snapshots: [Option<Arc<TraceSession>>; 2],
    prepare_tasks: [Option<Task<()>>; 2],
    pub(super) last_search_refresh: Instant,
    search_dirty: bool,
    search_refresh_task: Option<Task<()>>,
    task: Option<Task<()>>,
}

#[derive(Debug, PartialEq, Eq)]
enum LiveError {
    Failed(String),
    OverBudget,
}

#[derive(Debug, PartialEq, Eq)]
struct LiveStatus {
    source: LiveSource,
    state: LiveState,
    error: Option<LiveError>,
}

impl LiveStatus {
    fn new(source: LiveSource, state: LiveState, message: Option<String>) -> Self {
        let error = if state == LiveState::Stopped {
            message.map(LiveError::Failed)
        } else {
            None
        };
        Self {
            source,
            state,
            error,
        }
    }

    fn install(self, statuses: &mut [Option<Self>; 2]) -> bool {
        let slot = &mut statuses[self.source.index()];
        // A final clean shutdown must not erase a preceding failure. A
        // successful update from this same source clears its diagnostic.
        if self.state == LiveState::Stopped
            && self.error.is_none()
            && let Some(previous) = slot
        {
            let changed = previous.state != LiveState::Stopped;
            previous.state = LiveState::Stopped;
            return changed;
        }
        if slot.as_ref() == Some(&self) {
            return false;
        }
        *slot = Some(self);
        true
    }
}

#[derive(Default)]
struct LiveOutput {
    statuses: [Option<LiveStatus>; 2],
    snapshots: [Option<Arc<TraceSession>>; 2],
    remaining: usize,
}

impl LiveOutput {
    fn status(&mut self, status: LiveStatus) {
        status.install(&mut self.statuses);
    }

    fn take_delivery(&mut self) -> Self {
        Self {
            statuses: std::mem::take(&mut self.statuses),
            snapshots: std::mem::take(&mut self.snapshots),
            remaining: self.remaining,
        }
    }
}

impl LiveRuntime {
    pub(super) fn status_text(&self, message: Option<&str>) -> String {
        if self.user_stopped {
            return message.unwrap_or(t!("ui.live.stopped")).to_owned();
        }
        let statuses = self.statuses.iter().flatten();
        let errors = statuses
            .clone()
            .filter_map(|status| match status.error.as_ref()? {
                LiveError::Failed(message) => Some(message.clone()),
                LiveError::OverBudget => Some(tf!(
                    "ui.live.segment_over_budget",
                    source = match status.source {
                        LiveSource::Tracy => "Tracy",
                        LiveSource::Jfr => "JFR",
                    }
                )),
            });
        let diagnostics = self
            .startup_error
            .iter()
            .cloned()
            .chain(errors)
            .chain(message.map(str::to_owned))
            .collect::<Vec<_>>();
        if !diagnostics.is_empty() {
            return diagnostics.join(" · ");
        }
        if !self.active {
            return t!("ui.live.stopped").into();
        }
        statuses
            .filter_map(|status| match (status.source, status.state) {
                (LiveSource::Tracy, LiveState::Connecting) => Some(t!("ui.live.connecting_tracy")),
                (LiveSource::Tracy, LiveState::Streaming) => Some(t!("ui.live.tracy_connected")),
                (LiveSource::Tracy, LiveState::Reconnecting) => {
                    Some(t!("ui.live.reconnecting_tracy"))
                }
                (LiveSource::Jfr, LiveState::Connecting | LiveState::Reconnecting) => {
                    Some(t!("ui.live.connecting_jfr"))
                }
                (LiveSource::Jfr, LiveState::Streaming) => Some(t!("ui.live.jfr_connected")),
                (_, LiveState::Stopped) => None,
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    fn stop_streams(&mut self) {
        if self.active {
            self.complete = false;
        }
        for cancel in &self.cancel {
            cancel.cancel();
        }
        self.active = false;
    }
}

impl Drop for LiveRuntime {
    fn drop(&mut self) {
        self.stop_streams();
    }
}

// Each source drains its own bounded queue and builds its own immutable
// snapshots. Only the latest result is exchanged with the UI under the lock.
fn run_live_aggregator(
    source: LiveSource,
    receiver: mpsc::Receiver<LiveMessage>,
    output: Arc<Mutex<LiveOutput>>,
) {
    const INTERVAL: Duration = Duration::from_millis(500);
    let mut window = LiveSessionWindow::new(source, LIVE_SOURCE_WINDOW_BUDGET_BYTES);
    let mut dirty = false;
    let mut last_publish = Instant::now();

    loop {
        let received = if dirty {
            receiver.recv_timeout(INTERVAL.saturating_sub(last_publish.elapsed()))
        } else {
            receiver
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        let disconnected = matches!(received, Err(mpsc::RecvTimeoutError::Disconnected));
        if let Ok(message) = received {
            let status = match message {
                LiveMessage::Status {
                    source,
                    state,
                    message,
                } => LiveStatus::new(source, state, message),
                LiveMessage::Update(mut update) => {
                    let mut status = LiveStatus::new(source, update.state, update.message.take());
                    if window.push(*update) {
                        dirty = true;
                    } else {
                        status.error = Some(LiveError::OverBudget);
                    }
                    status
                }
            };
            output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .status(status);
        }

        if dirty && (disconnected || last_publish.elapsed() >= INTERVAL) {
            last_publish = Instant::now();
            let mut snapshot = window.snapshot();
            // Release a superseded snapshot only after unlocking the mailbox.
            let mut output = output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::swap(&mut output.snapshots[source.index()], &mut snapshot);
            dirty = false;
        }
        if disconnected {
            output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remaining -= 1;
            break;
        }
    }
}

impl Workspace {
    pub(super) fn clear_live(&mut self) {
        self.live_generation = self.live_generation.wrapping_add(1);
        self.live = None;
    }

    pub(super) fn start_live(&mut self, config: LiveConfig, cx: &mut Context<Self>) {
        self.clear_live();
        let generation = self.live_generation;
        let primary_source = if config.tracy.is_some() {
            LiveSource::Tracy
        } else {
            LiveSource::Jfr
        };
        if !self.has_loaded_session {
            // The first snapshot may be from the other analyzer.
            Arc::make_mut(&mut self.base.session).source_format = primary_source.format();
        }
        let mut receivers = Vec::new();
        let mut statuses = [None, None];
        let mut cancel = Vec::new();
        let mut channel = |source: LiveSource| {
            let (sender, receiver) = mpsc::sync_channel(2);
            let token = CancelToken::new();
            statuses[source.index()] = Some(LiveStatus::new(source, LiveState::Connecting, None));
            receivers.push((source, receiver));
            cancel.push(token.clone());
            (sender, token)
        };
        let mut target = None;
        let mut startup_error = None;

        if let Some(launch) = &config.launch {
            let mut command = Command::new(&launch.program);
            command
                .args(&launch.args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            ProcessTreeGuard::prepare(&mut command);
            match command.spawn() {
                Ok(child) => {
                    let process_tree = ProcessTreeGuard::attach(&child);
                    target = Some(LaunchedTarget {
                        child,
                        process_tree,
                    });
                }
                Err(error) => {
                    startup_error = Some(tf!(
                        "ui.live.target_failed",
                        program = launch.program.display(),
                        err = error
                    ));
                }
            }
        }

        if let Some((address, port)) = config.tracy {
            let (sender, token) = channel(LiveSource::Tracy);
            spawn_tracy_stream(address, port, sender, token);
        }

        let jfr_pid = if config.attach_launched_jfr {
            target
                .as_ref()
                .map(|target| target.child.id())
                .or(config.jfr_pid)
        } else {
            config.jfr_pid
        };
        if let Some(pid) = jfr_pid {
            let (sender, token) = channel(LiveSource::Jfr);
            spawn_jfr_stream(pid, insights_ingest::live::java_executable(), sender, token);
        }
        let active = !receivers.is_empty();
        let output = Arc::new(Mutex::new(LiveOutput {
            remaining: receivers.len(),
            ..Default::default()
        }));
        for (source, receiver) in receivers {
            let output = output.clone();
            thread::spawn(move || run_live_aggregator(source, receiver, output));
        }

        self.show_page(AppPage::Workspace, cx);
        self.has_loaded_session = true;
        if !active && startup_error.is_none() {
            startup_error = Some(t!("ui.live.no_analyzer").into());
        }
        self.status_message = None;
        self.live = Some(LiveRuntime {
            generation,
            statuses,
            startup_error,
            primary_source,
            jfr_source: None,
            cancel,
            _target: target.map(|target| target.watch(cx)),
            active,
            complete: !active,
            user_stopped: false,
            preparing: [false; 2],
            pending_snapshots: std::array::from_fn(|_| None),
            prepare_tasks: std::array::from_fn(|_| None),
            last_search_refresh: Instant::now(),
            search_dirty: false,
            search_refresh_task: None,
            task: None,
        });
        if !active {
            cx.notify();
            return;
        }

        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let delivery = output
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take_delivery();
                let complete = delivery.remaining == 0;
                let has_updates = complete
                    || delivery.statuses.iter().any(Option::is_some)
                    || delivery.snapshots.iter().any(Option::is_some);
                if has_updates {
                    let mut keep_running = true;
                    let _ = this.update(cx, |workspace, cx| {
                        if workspace.live_generation != generation {
                            keep_running = false;
                            return;
                        }
                        workspace.handle_live_delivery(delivery, cx);
                    });
                    if !keep_running {
                        break;
                    }
                }
                if complete {
                    break;
                }
            }
        });
        if let Some(live) = &mut self.live {
            live.task = Some(task);
        }
        cx.notify();
    }

    fn handle_live_delivery(&mut self, delivery: LiveOutput, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else { return };
        let mut changed = false;
        if !live.user_stopped {
            for status in delivery.statuses.into_iter().flatten() {
                changed |= status.install(&mut live.statuses);
            }
        }
        if delivery.remaining == 0 {
            live.active = false;
            live.complete = true;
            if !live.user_stopped {
                self.schedule_live_search_refresh(true, cx);
            }
            changed = true;
        }
        if changed {
            cx.notify();
        }
        for (index, session) in delivery.snapshots.into_iter().enumerate() {
            let Some(session) = session else {
                continue;
            };
            let source = if index == 0 {
                LiveSource::Tracy
            } else {
                LiveSource::Jfr
            };
            self.prepare_live_snapshot(source, session, cx);
        }
    }

    pub(super) fn prepare_live_snapshot(
        &mut self,
        source: LiveSource,
        session: Arc<TraceSession>,
        cx: &mut Context<Self>,
    ) {
        let index = source.index();
        let Some(live) = &mut self.live else {
            return;
        };
        if live.preparing[index] {
            live.pending_snapshots[index] = Some(session);
            return;
        }
        let generation = live.generation;
        live.preparing[index] = true;

        // A full-session query is independent of source alignment. Prepare
        // its hits alongside the immutable snapshot so the counter and F3
        // cursor never refer to different versions of the same lanes.
        let query = (self.page == AppPage::Workspace
            && !self.search_query.is_empty()
            && !self.sources.filter_search)
            .then(|| self.search_query.clone());
        let preparation = cx.background_executor().spawn(async move {
            let search = query.map(|query| {
                let matches = SearchMatches::find(session.clone(), None, &query);
                (query, Arc::new(matches))
            });
            (PreparedLiveSession::from_shared(session), search)
        });
        let task = cx.spawn(async move |workspace, cx| {
            let (prepared, search) = preparation.await;
            let _ = workspace.update(cx, |ws, cx| {
                if ws.live_generation != generation {
                    return;
                }
                if let Some((query, matches)) = search
                    && query == ws.search_query
                {
                    ws.search_matches.push(matches);
                }
                ws.install_live_snapshot(generation, source, prepared, cx);
            });
        });
        if let Some(live) = &mut self.live
            && live.generation == generation
        {
            live.prepare_tasks[index] = Some(task);
        }
    }

    pub(super) fn install_live_snapshot(
        &mut self,
        generation: u64,
        source: LiveSource,
        prepared: PreparedLiveSession,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = &self.live else {
            return;
        };
        if live.generation != generation {
            return;
        }
        let primary_source = live.primary_source;
        let jfr_source = live.jfr_source;
        if source == primary_source {
            self.update_live_primary_prepared(prepared, cx);
        } else if source == LiveSource::Jfr {
            if let Some(id) = jfr_source {
                self.update_live_source_prepared(id, prepared, cx);
            } else if prepared.session.total_slice_count() > 0
                || !prepared.session.frames.is_empty()
                || !prepared.session.counters.is_empty()
            {
                let id = self.add_live_prepared_source(prepared, cx);
                if let Some(live) = &mut self.live
                    && live.generation == generation
                {
                    live.jfr_source = Some(id);
                }
            }
        }
        if let Some(live) = &mut self.live
            && live.generation == generation
            && !self.search_query.is_empty()
        {
            live.search_dirty = true;
        }
        // Changed queries and selection-filtered searches need the final
        // local range. Only those misses need a separate throttled search.
        self.schedule_live_search_refresh(!self.search_pending(), cx);
        let pending = if let Some(live) = &mut self.live
            && live.generation == generation
        {
            live.prepare_tasks[source.index()] = None;
            live.preparing[source.index()] = false;
            live.pending_snapshots[source.index()].take()
        } else {
            None
        };
        if let Some(session) = pending {
            self.prepare_live_snapshot(source, session, cx);
        }
    }

    fn schedule_live_search_refresh(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.search_query.is_empty() {
            return;
        }
        let Some(live) = &mut self.live else {
            return;
        };
        let elapsed = live.last_search_refresh.elapsed();
        if !live.search_dirty && live.search_refresh_task.is_none() {
            return;
        }
        if force || !live.active || elapsed >= LIVE_SEARCH_THROTTLE {
            live.search_refresh_task = None;
            live.search_dirty = false;
            live.last_search_refresh = Instant::now();
            self.refresh_live_search(cx);
            return;
        }
        if live.search_refresh_task.is_some() {
            return;
        }
        let generation = live.generation;
        let delay = LIVE_SEARCH_THROTTLE.saturating_sub(elapsed);
        let workspace = cx.entity().downgrade();
        live.search_refresh_task = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(delay).await;
            let _ = workspace.update(cx, |ws, cx| {
                let Some(live) = &mut ws.live else {
                    return;
                };
                if live.generation != generation {
                    return;
                }
                live.search_refresh_task = None;
                live.search_dirty = false;
                live.last_search_refresh = Instant::now();
                if !ws.search_query.is_empty() {
                    ws.refresh_live_search(cx);
                }
            });
        }));
    }

    pub(super) fn stop_live(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.user_stopped = true;
            live.stop_streams();
        }
        self.status_message = Some(t!("ui.live.stopped").into());
        self.schedule_live_search_refresh(true, cx);
        cx.notify();
    }

    pub(super) fn live_active(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.active)
    }

    pub(super) fn live_can_save(&self) -> bool {
        self.live.as_ref().is_some_and(|live| {
            !live.active
                && live.complete
                && live.prepare_tasks.iter().all(Option::is_none)
                && live.pending_snapshots.iter().all(Option::is_none)
        }) && self.has_loaded_session
    }

    fn live_export_session(&self) -> anyhow::Result<TraceSession> {
        let sources: Vec<_> = self
            .source_views()
            .map(|source| (source.slot.session.clone(), source.mapping))
            .collect();
        merge_live_sessions(sources)
    }
}

fn merge_live_sessions(
    sources: Vec<(Arc<TraceSession>, insights_model::TimeMapping)>,
) -> anyhow::Result<TraceSession> {
    anyhow::ensure!(
        sources.iter().any(|(session, _)| {
            session.total_slice_count() > 0
                || !session.frames.is_empty()
                || !session.counters.is_empty()
        }),
        "no live recording data is available"
    );
    let origin = sources
        .iter()
        .map(|(_, mapping)| mapping.to_axis(0))
        .min()
        .unwrap_or_default();
    let mut merged = TraceSession::empty();
    merged.source_format = sources[0].0.source_format;
    merged.metadata = sources[0].0.metadata.clone();
    merged.device = sources[0].0.device.clone();
    let offsets = sources
        .iter()
        .map(|(_, mapping)| {
            u64::try_from(mapping.to_axis(0).saturating_sub(origin))
                .map_err(|_| anyhow::anyhow!("live recording timestamps exceed JSON limits"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    merged.start_ns = sources
        .iter()
        .map(|(session, mapping)| {
            u64::try_from(
                mapping
                    .to_axis(i128::from(session.start_ns))
                    .saturating_sub(origin),
            )
            .map_err(|_| anyhow::anyhow!("live recording timestamps exceed JSON limits"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?
        .into_iter()
        .min()
        .unwrap_or_default();
    merged.append_segments(
        sources
            .iter()
            .zip(offsets)
            .map(|((session, _), offset)| (session.as_ref(), offset)),
    );
    Ok(merged)
}

impl Workspace {
    pub(super) fn save_live_capture(&mut self, cx: &mut Context<Self>) {
        let session = match self.live_export_session() {
            Ok(session) => session,
            Err(error) => {
                self.status_message = Some(tf!("ui.live.save_failed", error = error));
                cx.notify();
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(t!("ui.live.save_title"))
                .set_file_name("live-capture.insights.json")
                .add_filter(t!("ui.live.saved_trace"), &["json"])
                .save_file()
                .await
            else {
                return;
            };
            let path = file.path().to_owned();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let output = File::create(&path)?;
                    serde_json::to_writer_pretty(BufWriter::new(output), &session)?;
                    Ok::<_, anyhow::Error>(path)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.status_message = Some(match result {
                    Ok(path) => {
                        ws.prefs.record_recent_file(path.clone());
                        ws.persist_preferences();
                        tf!("ui.live.saved", path = path.display())
                    }
                    Err(error) => tf!("ui.live.save_failed", error = error),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_ingest::live::LiveUpdate;

    #[test]
    fn live_source_failure_survives_other_stream_and_trailing_stop() {
        let mut output = LiveOutput::default();
        let failure = "JFR attach failed";
        output.status(LiveStatus::new(
            LiveSource::Jfr,
            LiveState::Stopped,
            Some(failure.into()),
        ));
        output.status(LiveStatus::new(LiveSource::Jfr, LiveState::Stopped, None));
        let mut statuses = output.take_delivery().statuses;
        output.status(LiveStatus::new(
            LiveSource::Tracy,
            LiveState::Streaming,
            None,
        ));
        for status in output.take_delivery().statuses.into_iter().flatten() {
            status.install(&mut statuses);
        }
        let jfr = LiveSource::Jfr.index();
        assert_eq!(
            statuses[jfr].as_ref().unwrap().error,
            Some(LiveError::Failed(failure.into()))
        );
        LiveStatus::new(LiveSource::Jfr, LiveState::Streaming, None).install(&mut statuses);
        assert!(statuses[jfr].as_ref().unwrap().error.is_none());
    }

    #[test]
    fn live_stop_keeps_the_budget_warning_but_marks_the_source_stopped() {
        let mut output = LiveOutput::default();
        output.status(LiveStatus {
            source: LiveSource::Tracy,
            state: LiveState::Streaming,
            error: Some(LiveError::OverBudget),
        });
        output.status(LiveStatus::new(LiveSource::Tracy, LiveState::Stopped, None));
        let status = output.statuses[LiveSource::Tracy.index()].as_ref().unwrap();
        assert_eq!(status.state, LiveState::Stopped);
        assert_eq!(status.error, Some(LiveError::OverBudget));
    }

    #[test]
    fn live_collectors_flush_independently_and_complete_once_both_disconnect() {
        let output = Arc::new(Mutex::new(LiveOutput {
            remaining: 2,
            ..Default::default()
        }));
        for (index, source) in [LiveSource::Tracy, LiveSource::Jfr].into_iter().enumerate() {
            let (tx, rx) = mpsc::sync_channel(2);
            tx.send(LiveMessage::Update(Box::new(LiveUpdate {
                source,
                segment_id: 0,
                state: LiveState::Streaming,
                message: None,
                session: TraceSession {
                    source_format: source.format(),
                    end_ns: 42,
                    ..TraceSession::empty()
                },
            })))
            .unwrap();
            drop(tx);
            run_live_aggregator(source, rx, output.clone());
            let mut out = output.lock().unwrap();
            let delivery = out.take_delivery();
            assert_eq!(delivery.remaining, 1 - index);
            assert_eq!(delivery.snapshots[index].as_ref().unwrap().end_ns, 42);
            assert!(delivery.snapshots[1 - index].is_none());
            assert_eq!(out.remaining, 1 - index);
            assert!(out.snapshots.iter().all(Option::is_none));
        }
    }

    #[test]
    fn merge_live_sessions_projects_sources_to_one_axis() {
        use insights_model::{RawSlice, SourceFormat, TimeMapping, Track, TrackKind};

        fn session(format: SourceFormat, name: &str, start_ns: u64) -> Arc<TraceSession> {
            let mut session = TraceSession {
                source_format: format,
                start_ns,
                end_ns: start_ns + 100,
                ..TraceSession::empty()
            };
            let category_id = session.strings.intern("cpu");
            let name_id = session.strings.intern(name);
            session.tracks.push(Track::from_raw_slices(
                0,
                name_id,
                TrackKind::Thread { tid: 1 },
                None,
                vec![RawSlice {
                    start_ns,
                    dur_ns: 100,
                    depth: 0,
                    name_id,
                    category_id,
                    correlation_key: None,
                }],
            ));
            Arc::new(session)
        }

        let merged = merge_live_sessions(vec![
            (
                session(SourceFormat::Tracy, "tracy", 100),
                TimeMapping::new(100, 0),
            ),
            (
                session(SourceFormat::Jfr, "jfr", 0),
                TimeMapping::new(0, 50),
            ),
        ])
        .unwrap();

        assert_eq!(merged.start_ns, 100);
        assert_eq!(merged.end_ns, 250);
        assert_eq!(merged.tracks.len(), 2);
        let starts: Vec<_> = merged
            .tracks
            .iter()
            .map(|track| track.slice(0, 0).unwrap().start_ns)
            .collect();
        assert_eq!(starts, vec![100, 150]);
    }
}
