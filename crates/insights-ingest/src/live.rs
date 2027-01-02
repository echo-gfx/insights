//! Bounded rolling windows for incremental analyzer output.

pub mod discovery;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    mpsc::{self, SyncSender},
};
use std::thread;
use std::time::{Duration, Instant};

use crate::jfr::LiveBatch;
use anyhow::{Context, Result};
use insights_model::TraceSession;
use insights_tools::process::{CancelToken, ProcessTreeGuard};
use insights_tools::{ToolKind, discover};

pub const LIVE_SESSION_BUDGET_BYTES: usize = 512 * 1024 * 1024;
/// Two source windows fit alongside Tracy's Worker and materialized snapshots.
pub const LIVE_SOURCE_WINDOW_BUDGET_BYTES: usize = LIVE_SESSION_BUDGET_BYTES / 8;
/// Tracy 0.15.1 needs more than the retained-window budget to stay connected.
pub const TRACY_WORKER_BUDGET_BYTES: usize = LIVE_SESSION_BUDGET_BYTES / 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LiveSource {
    Tracy,
    Jfr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveState {
    Connecting,
    Streaming,
    Reconnecting,
    Stopped,
}

/// One update from a live analyzer. A repeated segment ID replaces its prior
/// snapshot, which lets open Tracy zones grow without duplicating old events.
#[derive(Clone, Debug)]
pub struct LiveUpdate {
    pub source: LiveSource,
    pub segment_id: u64,
    pub session: TraceSession,
    pub state: LiveState,
    pub message: Option<String>,
}

#[derive(Clone, Debug)]
pub enum LiveMessage {
    Update(Box<LiveUpdate>),
    Status {
        source: LiveSource,
        state: LiveState,
        message: Option<String>,
    },
}

struct ManagedChild {
    child: std::process::Child,
    process_tree: ProcessTreeGuard,
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            self.process_tree.terminate(&mut self.child);
            let _ = self.child.wait();
        }
    }
}

/// Start the JDK helper that attaches to a local JVM and streams JFR events.
pub fn spawn_jfr_stream(
    pid: u32,
    java: PathBuf,
    messages: SyncSender<LiveMessage>,
    cancel: CancelToken,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        if let Err(error) = run_jfr_stream(pid, &java, &messages, &cancel) {
            let _ = messages.send(LiveMessage::Status {
                source: LiveSource::Jfr,
                state: LiveState::Stopped,
                message: Some(format!("JFR live stream failed: {error:#}")),
            });
        }
    })
}

pub fn spawn_tracy_stream(
    address: String,
    port: u16,
    messages: SyncSender<LiveMessage>,
    cancel: CancelToken,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let _ = messages.send(LiveMessage::Status {
            source: LiveSource::Tracy,
            state: LiveState::Connecting,
            message: Some(format!("Connecting to Tracy at {address}:{port}")),
        });
        let status = messages.clone();
        let connection_status = status.clone();
        let result = insights_tracy::stream_live(
            &address,
            port,
            insights_tracy::LiveLimits {
                worker_bytes: TRACY_WORKER_BUDGET_BYTES,
                snapshot_bytes: LIVE_SOURCE_WINDOW_BUDGET_BYTES,
            },
            Duration::from_millis(500),
            cancel,
            move |segment_id, session| {
                if session.total_slice_count() > 0
                    || !session.frames.is_empty()
                    || !session.counters.is_empty()
                {
                    let _ = messages.send(LiveMessage::Update(Box::new(LiveUpdate {
                        source: LiveSource::Tracy,
                        segment_id,
                        session,
                        state: LiveState::Streaming,
                        message: None,
                    })));
                }
            },
            move |connected| {
                let _ = connection_status.send(LiveMessage::Status {
                    source: LiveSource::Tracy,
                    state: if connected {
                        LiveState::Streaming
                    } else {
                        LiveState::Reconnecting
                    },
                    message: Some(if connected {
                        "Tracy connected or reconnected".into()
                    } else {
                        "Tracy connection lost, reconnecting".into()
                    }),
                });
            },
        );
        let message = result.err().map(|error| {
            format!(
                "Tracy live stream failed: {error}. Verify the target uses a compatible TRACY_ON_DEMAND client and is accepting connections."
            )
        });
        let _ = status.send(LiveMessage::Status {
            source: LiveSource::Tracy,
            state: LiveState::Stopped,
            message,
        });
    })
}

pub fn java_executable() -> PathBuf {
    if let Some(path) = std::env::var_os("INSIGHTS_JAVA") {
        return PathBuf::from(path);
    }
    if let Some(jfr) = discover(ToolKind::Jfr) {
        let name = if cfg!(windows) { "java.exe" } else { "java" };
        if let Some(path) = jfr.executable.parent().map(|parent| parent.join(name))
            && path.is_file()
        {
            return path;
        }
    }
    PathBuf::from(if cfg!(windows) { "java.exe" } else { "java" })
}

fn run_jfr_stream(
    pid: u32,
    java: &Path,
    messages: &SyncSender<LiveMessage>,
    cancel: &CancelToken,
) -> Result<()> {
    use std::fs;

    let source_dir = tempfile::tempdir().context("create temporary JFR helper directory")?;
    let helper = source_dir.path().join("live_jfr.java");
    fs::write(&helper, include_str!("../assets/live_jfr.java")).context("write JFR live helper")?;
    let mut command = Command::new(java);
    command
        .arg("--source")
        .arg("17")
        .arg("--add-modules")
        .arg("jdk.attach,jdk.management.jfr")
        .arg(helper)
        .arg(pid.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    ProcessTreeGuard::prepare(&mut command);
    let child = command
        .spawn()
        .with_context(|| format!("start JDK 17+ live JFR helper with '{}'", java.display()))?;
    let mut child = ManagedChild {
        process_tree: ProcessTreeGuard::attach(&child),
        child,
    };
    let mut stdin = child.child.stdin.take().context("open JFR helper stdin")?;
    let stdout = child
        .child
        .stdout
        .take()
        .context("open JFR helper stdout")?;
    let stderr = child
        .child
        .stderr
        .take()
        .context("open JFR helper stderr")?;
    enum HelperLine {
        Stdout(std::io::Result<String>),
        Stderr(String),
    }
    let (line_sender, line_receiver) = mpsc::sync_channel(256);
    let stderr_sender = line_sender.clone();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if line_sender.send(HelperLine::Stdout(line)).is_err() {
                return;
            }
        }
    });
    let stderr_reader = thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if stderr_sender.send(HelperLine::Stderr(line)).is_err() {
                return;
            }
        }
    });

    let mut started = false;
    let _ = messages.send(LiveMessage::Status {
        source: LiveSource::Jfr,
        state: LiveState::Connecting,
        message: Some(format!("Connecting to JFR in JVM {pid}")),
    });
    let mut batch = LiveBatch::new();
    let mut segment_id = 0_u64;
    let mut last_flush = Instant::now();
    let mut stopped = false;
    let mut stop_deadline = None;
    let mut diagnostics = VecDeque::with_capacity(16);
    let mut helper_error = None;
    'read: loop {
        if cancel.is_cancelled() && !stopped {
            let _ = stdin.write_all(b"STOP\n");
            let _ = stdin.flush();
            stopped = true;
            stop_deadline = Some(Instant::now() + Duration::from_secs(2));
        }
        let first_line = match line_receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => Some(line),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        };
        // Bound each drain even when the helper continuously fills the pipe.
        for line in first_line
            .into_iter()
            .chain(line_receiver.try_iter())
            .take(256)
        {
            let line = match line {
                HelperLine::Stdout(line) => line.context("read live JFR helper output")?,
                HelperLine::Stderr(detail) => {
                    if diagnostics.len() == 16 {
                        diagnostics.pop_front();
                    }
                    diagnostics.push_back(detail);
                    continue;
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            let record: serde_json::Value =
                serde_json::from_str(&line).context("decode live JFR event")?;
            if let Some(error) = record.get("_error") {
                // Publish the valid prefix of the batch before the terminal
                // diagnostic, even if the helper exits between flushes.
                helper_error = Some(format!("JFR helper reported an error: {error}"));
                break 'read;
            }
            match record.get("_control") {
                Some(control) if control == "ready" => {
                    started = true;
                    let _ = messages.send(LiveMessage::Status {
                        source: LiveSource::Jfr,
                        state: LiveState::Streaming,
                        message: Some(format!("JFR attached to JVM {pid}")),
                    });
                }
                Some(_) => {}
                None => batch.push(&record)?,
            }
        }
        if last_flush.elapsed() >= Duration::from_millis(250) {
            if let Some(session) = std::mem::replace(&mut batch, LiveBatch::new()).finish()? {
                let _ = messages.send(LiveMessage::Update(Box::new(LiveUpdate {
                    source: LiveSource::Jfr,
                    segment_id,
                    session,
                    state: LiveState::Streaming,
                    message: None,
                })));
                segment_id = segment_id.saturating_add(1);
            }
            last_flush = Instant::now();
        }
        if stop_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            if child.child.try_wait()?.is_none() {
                child.process_tree.terminate(&mut child.child);
                let _ = child.child.wait();
            }
            break;
        }
    }
    // A reader can still be blocked on a full queue after forced shutdown.
    drop(line_receiver);
    if let Some(session) = batch.finish()? {
        let _ = messages.send(LiveMessage::Update(Box::new(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id,
            session,
            state: LiveState::Stopped,
            message: None,
        })));
    }
    let _ = stdin.write_all(b"STOP\n");
    let _ = stdin.flush();
    let stop_deadline = Instant::now() + Duration::from_secs(2);
    let mut exit_status = child.child.try_wait()?;
    while exit_status.is_none() && Instant::now() < stop_deadline {
        thread::sleep(Duration::from_millis(25));
        exit_status = child.child.try_wait()?;
    }
    if exit_status.is_none() {
        child.process_tree.terminate(&mut child.child);
        exit_status = Some(child.child.wait()?);
    }
    let _ = reader.join();
    let _ = stderr_reader.join();
    let final_message = helper_error
        .or_else(|| {
            (!stopped && (!started || exit_status.is_some_and(|status| !status.success())))
                .then(|| "JFR helper exited before streaming completed".to_owned())
        })
        .map(|mut message| {
            if !diagnostics.is_empty() {
                message.push_str(": ");
                message.push_str(&diagnostics.make_contiguous().join(" | "));
            }
            message
        });
    let _ = messages.send(LiveMessage::Status {
        source: LiveSource::Jfr,
        state: LiveState::Stopped,
        message: final_message,
    });
    Ok(())
}

struct Segment {
    id: u64,
    session: Arc<TraceSession>,
    bytes: usize,
    offset_ns: u64,
}

/// Retains complete analyzer segments under a conservative approximate budget.
/// The currently active segment is replaceable while the analyzer is streaming.
pub struct LiveSessionWindow {
    source: LiveSource,
    max_bytes: usize,
    bytes: usize,
    segments: VecDeque<Segment>,
    clock_id: Option<String>,
    clock_origin_ns: Option<u64>,
    tail_ns: u64,
}

impl LiveSessionWindow {
    pub fn new(source: LiveSource, max_bytes: usize) -> Self {
        Self {
            source,
            max_bytes: max_bytes.max(1),
            bytes: 0,
            segments: VecDeque::new(),
            clock_id: None,
            clock_origin_ns: None,
            tail_ns: 0,
        }
    }

    pub fn push(&mut self, update: LiveUpdate) -> bool {
        if update.source != self.source || update.session.source_format != self.source.format() {
            return false;
        }
        let bytes = update.session.estimated_memory_bytes();
        if bytes > self.max_bytes {
            return false;
        }
        // Validate before taking the previous snapshot. A rejected update
        // must leave both the active segment and its history intact.
        let offset_ns = if self
            .segments
            .back()
            .is_some_and(|s| s.id == update.segment_id)
        {
            let previous = self.segments.pop_back().expect("active segment");
            self.bytes -= previous.bytes;
            previous.offset_ns
        } else {
            self.segment_offset(&update.session)
        };
        self.tail_ns = self
            .tail_ns
            .max(offset_ns.saturating_add(update.session.end_ns));
        while self.bytes > self.max_bytes - bytes {
            let expired = self.segments.pop_front().expect("retained segment");
            self.bytes -= expired.bytes;
        }
        self.bytes += bytes;
        self.segments.push_back(Segment {
            id: update.segment_id,
            session: Arc::new(update.session),
            bytes,
            offset_ns,
        });
        true
    }

    pub fn snapshot(&self) -> Option<Arc<TraceSession>> {
        let first = self.segments.front()?;
        if self.segments.len() == 1
            && first.offset_ns == 0
            && first.session.metadata.clock_origin_ns == self.clock_origin_ns
        {
            return Some(first.session.clone());
        }
        let mut ordered: Vec<&Segment> = self.segments.iter().collect();
        ordered.sort_by_key(|seg| (seg.offset_ns.saturating_add(seg.session.start_ns), seg.id));
        let template = ordered[0];
        let min_start = template.offset_ns.saturating_add(template.session.start_ns);
        let mut session = TraceSession {
            source_format: template.session.source_format,
            metadata: template.session.metadata.clone(),
            device: template.session.device.clone(),
            start_ns: min_start,
            end_ns: min_start,
            ..TraceSession::empty()
        };
        session.metadata.clock_id = self.clock_id.clone();
        session.metadata.clock_origin_ns = self.clock_origin_ns;

        session.append_segments(
            ordered
                .into_iter()
                .map(|s| (s.session.as_ref(), s.offset_ns)),
        );
        Some(Arc::new(session))
    }

    fn segment_offset(&mut self, session: &TraceSession) -> u64 {
        if self.segments.is_empty() {
            self.clock_id = session.metadata.clock_id.clone();
            self.clock_origin_ns = session.metadata.clock_origin_ns;
            return 0;
        }
        if self.clock_id.is_none() || self.clock_id != session.metadata.clock_id {
            return self.tail_ns;
        }
        let (Some(base), Some(current)) = (self.clock_origin_ns, session.metadata.clock_origin_ns)
        else {
            return self.tail_ns;
        };
        if current >= base {
            return current - base;
        }
        // A long JFR event may arrive after later events have been shown.
        // Move the common origin back without changing their absolute times.
        let shift = base - current;
        self.clock_origin_ns = Some(current);
        for segment in &mut self.segments {
            segment.offset_ns = segment.offset_ns.saturating_add(shift);
        }
        self.tail_ns = self.tail_ns.saturating_add(shift);
        0
    }
}

impl LiveSource {
    pub const fn index(self) -> usize {
        match self {
            Self::Tracy => 0,
            Self::Jfr => 1,
        }
    }

    pub const fn format(self) -> insights_model::SourceFormat {
        match self {
            Self::Tracy => insights_model::SourceFormat::Tracy,
            Self::Jfr => insights_model::SourceFormat::Jfr,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{FrameRecord, Track, TrackKind};
    use std::process::Stdio;

    fn trace(format: insights_model::SourceFormat, origin: u64, duration: u64) -> TraceSession {
        let mut session = TraceSession {
            source_format: format,
            ..TraceSession::empty()
        };
        session.metadata.clock_id = Some("unix_realtime".into());
        session.metadata.clock_origin_ns = Some(origin);
        session.start_ns = 0;
        session.end_ns = duration;
        let name = session.strings.intern("frame");
        session.frames.push(FrameRecord {
            frame_number: 1,
            start_ns: 0,
            end_ns: duration,
        });
        session.tracks.push(Track::from_raw_slices(
            0,
            name,
            TrackKind::Thread { tid: 1 },
            None,
            Vec::new(),
        ));
        session
    }

    #[test]
    fn replaces_active_segment_and_keeps_clock_aligned_segments() {
        let mut window = LiveSessionWindow::new(LiveSource::Jfr, 1_000_000);
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 0,
            session: trace(insights_model::SourceFormat::Jfr, 1_000_000, 20),
            state: LiveState::Streaming,
            message: None,
        }));
        let first_snapshot = window.snapshot().unwrap();
        assert!(Arc::ptr_eq(
            &first_snapshot,
            &window.segments.front().unwrap().session
        ));
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 0,
            session: trace(insights_model::SourceFormat::Jfr, 1_000_000, 40),
            state: LiveState::Streaming,
            message: None,
        }));
        let replaced_snapshot = window.snapshot().unwrap();
        assert!(Arc::ptr_eq(
            &replaced_snapshot,
            &window.segments.back().unwrap().session
        ));
        assert_eq!(first_snapshot.end_ns, 20);
        assert_eq!(window.snapshot().unwrap().end_ns, 40);
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 1,
            session: trace(insights_model::SourceFormat::Jfr, 1_000_050, 25),
            state: LiveState::Streaming,
            message: None,
        }));
        let merged = window.snapshot().unwrap();
        assert_eq!(merged.end_ns, 75);
        assert_eq!(merged.frames[1].start_ns, 50);
    }

    #[test]
    fn evicts_old_segments_to_stay_within_estimated_budget() {
        let sample = trace(insights_model::SourceFormat::Tracy, 0, 1);
        let bytes = sample.estimated_memory_bytes();
        let mut window = LiveSessionWindow::new(LiveSource::Tracy, bytes + 1);
        for id in 0..3 {
            assert!(window.push(LiveUpdate {
                source: LiveSource::Tracy,
                segment_id: id,
                session: sample.clone(),
                state: LiveState::Reconnecting,
                message: None,
            }));
        }
        assert_eq!(window.segments.len(), 1);
        assert_eq!(window.segments.front().unwrap().id, 2);
        assert!(window.bytes <= bytes + 1);
    }

    #[test]
    fn rolling_a_calibrated_window_keeps_its_original_clock_origin() {
        let sample = trace(insights_model::SourceFormat::Jfr, 1_000, 20);
        let mut window =
            LiveSessionWindow::new(LiveSource::Jfr, sample.estimated_memory_bytes() + 1);
        for id in 0..3 {
            assert!(window.push(LiveUpdate {
                source: LiveSource::Jfr,
                segment_id: id,
                session: trace(insights_model::SourceFormat::Jfr, 1_000 + id * 50, 20,),
                state: LiveState::Streaming,
                message: None,
            }));
        }
        let session = window.snapshot().unwrap();
        assert_eq!(session.start_ns, 100);
        assert_eq!(session.end_ns, 120);
        assert_eq!(session.metadata.clock_origin_ns, Some(1_000));
    }

    #[test]
    fn rolling_an_uncalibrated_window_keeps_monotonic_source_coordinates() {
        let sample = trace(insights_model::SourceFormat::Tracy, 1_000, 20);
        let bytes = sample.estimated_memory_bytes();
        let mut window = LiveSessionWindow::new(LiveSource::Tracy, bytes + 1);
        for id in 0..3 {
            let mut session = trace(insights_model::SourceFormat::Tracy, 1_000, 20);
            session.metadata.clock_id = None;
            session.metadata.clock_origin_ns = None;
            assert!(window.push(LiveUpdate {
                source: LiveSource::Tracy,
                segment_id: id,
                session,
                state: LiveState::Streaming,
                message: None,
            }));
        }
        let session = window.snapshot().unwrap();
        assert_eq!(session.start_ns, 40);
        assert_eq!(session.end_ns, 60);
        assert_eq!(session.frames[0].start_ns, 40);
    }

    #[test]
    fn rejects_updates_for_another_source_or_format() {
        let mut window = LiveSessionWindow::new(LiveSource::Tracy, 1_000_000);
        assert!(!window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 0,
            session: trace(insights_model::SourceFormat::Jfr, 0, 10),
            state: LiveState::Streaming,
            message: None,
        }));
    }

    #[test]
    fn rejects_a_single_segment_that_exceeds_its_window_budget() {
        let session = trace(insights_model::SourceFormat::Jfr, 0, 10);
        let budget = session.estimated_memory_bytes().saturating_sub(1).max(1);
        let mut window = LiveSessionWindow::new(LiveSource::Jfr, budget);
        assert!(!window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 0,
            session,
            state: LiveState::Streaming,
            message: None,
        }));
        assert_eq!(window.bytes, 0);
        assert!(window.snapshot().is_none());
    }

    #[test]
    fn oversized_replacement_keeps_the_previous_active_segment() {
        let session = trace(insights_model::SourceFormat::Jfr, 0, 10);
        let budget = session.estimated_memory_bytes() + 1;
        let mut window = LiveSessionWindow::new(LiveSource::Jfr, budget);
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 0,
            session: session.clone(),
            state: LiveState::Streaming,
            message: None,
        }));
        let mut oversized = session;
        oversized.strings.intern("x".repeat(2_000));
        assert!(!window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 0,
            session: oversized,
            state: LiveState::Streaming,
            message: None,
        }));
        assert_eq!(window.snapshot().unwrap().end_ns, 10);
        assert!(window.bytes <= budget);
    }

    #[test]
    fn growing_active_segment_evicts_older_segments_before_rejecting_data() {
        let first = trace(insights_model::SourceFormat::Tracy, 0, 10);
        let segment_bytes = first.estimated_memory_bytes();
        let budget = segment_bytes * 2;
        let mut window = LiveSessionWindow::new(LiveSource::Tracy, budget);
        for id in 0..2 {
            assert!(window.push(LiveUpdate {
                source: LiveSource::Tracy,
                segment_id: id,
                session: first.clone(),
                state: LiveState::Streaming,
                message: None,
            }));
        }
        let mut grown = first;
        grown
            .strings
            .intern("x".repeat(segment_bytes.saturating_div(2)));

        assert!(window.push(LiveUpdate {
            source: LiveSource::Tracy,
            segment_id: 1,
            session: grown,
            state: LiveState::Streaming,
            message: None,
        }));
        assert_eq!(window.segments.len(), 1);
        assert_eq!(window.segments.front().unwrap().id, 1);
        assert!(window.bytes <= budget);
    }

    fn available_jdk() -> Option<PathBuf> {
        let java = java_executable();
        let version = Command::new(&java)
            .arg("-version")
            .output()
            .ok()
            .map(|output| {
                String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            });
        let version_major = version.as_deref().and_then(|line| {
            let version = line.split('"').nth(1)?;
            let major = version.split('.').next()?.parse::<u32>().ok()?;
            Some(if major == 1 {
                version.split('.').nth(1)?.parse().ok()?
            } else {
                major
            })
        });
        version_major.filter(|&major| major >= 17).map(|_| java)
    }

    #[test]
    fn attaches_to_a_running_jvm_streams_events_and_stops_cleanly() {
        let Some(java) = available_jdk() else {
            eprintln!("JDK 17+ not available, skipping live JFR integration test");
            return;
        };

        let directory = tempfile::tempdir().unwrap();
        let target_source = directory.path().join("JfrStreamProbe.java");
        std::fs::write(
            &target_source,
            r#"class JfrStreamProbe {
    public static void main(String[] args) throws Exception {
        volatileWork();
    }
    static volatile long state;
    static void volatileWork() throws Exception {
        while (true) {
            long until = System.nanoTime() + 8_000_000L;
            while (System.nanoTime() < until) state++;
            Thread.sleep(2L);
        }
    }
}
"#,
        )
        .unwrap();
        let mut target_command = Command::new(&java);
        target_command
            .arg("--source")
            .arg("17")
            .arg(target_source)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        ProcessTreeGuard::prepare(&mut target_command);
        let target = target_command.spawn();
        let Ok(target) = target else {
            return;
        };
        let mut target = ManagedChild {
            process_tree: ProcessTreeGuard::attach(&target),
            child: target,
        };
        let (messages, updates) = mpsc::sync_channel(2);
        let cancel = CancelToken::new();
        let helper = spawn_jfr_stream(target.child.id(), java, messages, cancel.clone());
        let deadline = Instant::now() + Duration::from_secs(35);
        let mut received_events = false;
        let mut failure = None;
        while Instant::now() < deadline && !received_events {
            match updates.recv_timeout(Duration::from_millis(250)) {
                Ok(LiveMessage::Update(update)) => {
                    received_events = update.session.source_format
                        == insights_model::SourceFormat::Jfr
                        && (update.session.total_slice_count() > 0
                            || !update.session.counters.is_empty());
                }
                Ok(LiveMessage::Status {
                    state: LiveState::Stopped,
                    message: Some(message),
                    ..
                }) => failure = Some(message),
                Ok(LiveMessage::Status { .. }) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if failure.is_some() {
                break;
            }
        }
        cancel.cancel();
        let stop_deadline = Instant::now() + Duration::from_secs(5);
        while !helper.is_finished() && Instant::now() < stop_deadline {
            let _ = updates.recv_timeout(Duration::from_millis(100));
        }
        assert!(
            helper.is_finished(),
            "JFR helper did not stop after cancellation"
        );
        let _ = helper.join();
        let _ = target.child.try_wait();
        assert!(received_events, "JFR attach failed: {failure:?}");
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_kills_a_jfr_helper_that_ignores_stop() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let java = directory.path().join("stuck-java");
        std::fs::write(&java, "#!/bin/sh\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let (messages, _receiver) = mpsc::sync_channel(8);
        let worker = thread::spawn(move || run_jfr_stream(42, &java, &messages, &worker_cancel));
        thread::sleep(Duration::from_millis(150));
        cancel.cancel();

        assert!(worker.join().unwrap().is_ok());
    }

    #[test]
    fn late_arriving_earlier_jfr_segment_rebases_clock_without_shifting_to_tail() {
        use insights_model::RawSlice;

        let make_jfr = |origin_ns: u64, dur_ns: u64, slice_name: &str| {
            let mut session = TraceSession {
                source_format: insights_model::SourceFormat::Jfr,
                start_ns: 0,
                end_ns: dur_ns,
                ..TraceSession::empty()
            };
            session.metadata.clock_id = Some("unix_realtime".into());
            session.metadata.clock_origin_ns = Some(origin_ns);
            let tname = session.strings.intern("Worker/1");
            let cat = session.strings.intern("jfr.thread.wait");
            let name = session.strings.intern(slice_name);
            session.tracks.push(Track::from_raw_slices(
                0,
                tname,
                TrackKind::Thread { tid: 1 },
                None,
                vec![RawSlice {
                    start_ns: 0,
                    dur_ns,
                    depth: 0,
                    name_id: name,
                    category_id: cat,
                    correlation_key: None,
                }],
            ));
            session
        };

        let mut window = LiveSessionWindow::new(LiveSource::Jfr, 1_000_000);
        // Initial batch arrives at t = 200 ms .. 300 ms.
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 0,
            session: make_jfr(200_000_000, 100_000_000, "LateBatch"),
            state: LiveState::Streaming,
            message: None,
        }));
        // Long event started earlier at t = 40 ms and ended at t = 240 ms.
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 1,
            session: make_jfr(40_000_000, 200_000_000, "LongEvent"),
            state: LiveState::Streaming,
            message: None,
        }));

        let merged = window.snapshot().unwrap();
        assert_eq!(merged.metadata.clock_origin_ns, Some(40_000_000));
        assert_eq!(merged.start_ns, 0);
        assert_eq!(merged.end_ns, 260_000_000);
        assert_eq!(merged.tracks.len(), 1);
        let lane = &merged.tracks[0].lanes()[0];
        assert_eq!(lane.len(), 1);
        assert_eq!(lane.start_ns(0), 0);
        assert_eq!(lane.dur_ns(0), 200_000_000);
        assert_eq!(merged.tracks[0].lanes()[1].start_ns(0), 160_000_000);
        assert_eq!(merged.tracks[0].lanes()[1].dur_ns(0), 100_000_000);
    }

    #[test]
    fn rolling_eviction_keeps_earliest_start_across_all_retained_segments() {
        let s0 = trace(insights_model::SourceFormat::Jfr, 1_000_000, 10_000);
        let bytes = s0.estimated_memory_bytes();
        // Fit two segments so segment 0 is evicted when segment 2 arrives.
        let mut window = LiveSessionWindow::new(LiveSource::Jfr, bytes * 2 + 16);
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 0,
            session: trace(insights_model::SourceFormat::Jfr, 1_000_000, 10_000),
            state: LiveState::Streaming,
            message: None,
        }));
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 1,
            session: trace(insights_model::SourceFormat::Jfr, 1_200_000, 10_000),
            state: LiveState::Streaming,
            message: None,
        }));
        assert!(window.push(LiveUpdate {
            source: LiveSource::Jfr,
            segment_id: 2,
            session: trace(insights_model::SourceFormat::Jfr, 1_140_000, 20_000),
            state: LiveState::Streaming,
            message: None,
        }));
        let merged = window.snapshot().unwrap();
        assert_eq!(window.segments.len(), 2);
        // Earliest retained segment started at 1_140_000 (offset 140_000 from 1_000_000).
        assert_eq!(merged.start_ns, 140_000);
        assert_eq!(merged.end_ns, 210_000);
    }

    #[cfg(unix)]
    #[test]
    fn failing_jfr_helper_emits_single_stopped_status_with_diagnostic() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let java = directory.path().join("failing-java");
        std::fs::write(&java, "#!/bin/sh\necho 'attach refused' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (sender, receiver) = mpsc::sync_channel(8);
        let cancel = CancelToken::new();
        run_jfr_stream(999_999, &java, &sender, &cancel).unwrap();
        drop(sender);

        let stopped: Vec<Option<String>> = receiver
            .into_iter()
            .filter_map(|msg| match msg {
                LiveMessage::Status {
                    state: LiveState::Stopped,
                    message,
                    ..
                } => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(stopped.len(), 1);
        let message = stopped[0].as_deref().unwrap();
        assert!(message.contains("attach refused"), "got: {message}");
    }

    #[test]
    fn live_jfr_exits_after_target_vm_and_preserves_sleep_time_ns() {
        let Some(java) = available_jdk() else {
            eprintln!("JDK 17+ not available, skipping live JFR integration test");
            return;
        };

        let directory = tempfile::tempdir().unwrap();
        let target_source = directory.path().join("JfrSleepExitProbe.java");
        std::fs::write(
            &target_source,
            r#"class JfrSleepExitProbe {
    public static void main(String[] args) throws Exception {
        Thread.currentThread().setName("JfrSleepExitProbe");
        while (System.in.available() == 0) Thread.sleep(50L);
    }
}
"#,
        )
        .unwrap();
        let mut target_command = Command::new(&java);
        target_command
            .arg("--source")
            .arg("17")
            .arg(target_source)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        ProcessTreeGuard::prepare(&mut target_command);
        let Ok(target) = target_command.spawn() else {
            return;
        };
        let mut target = ManagedChild {
            process_tree: ProcessTreeGuard::attach(&target),
            child: target,
        };

        let (messages, updates) = mpsc::sync_channel(16);
        let cancel = CancelToken::new();
        let helper = spawn_jfr_stream(target.child.id(), java, messages, cancel.clone());

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut saw_sleep_time_ns = false;
        let mut helper_stopped = false;
        let mut failure = None;
        while Instant::now() < deadline && !helper_stopped {
            match updates.recv_timeout(Duration::from_millis(200)) {
                Ok(LiveMessage::Update(update)) if !saw_sleep_time_ns => {
                    let s = &update.session;
                    saw_sleep_time_ns = s.tracks.iter().any(|track| {
                        s.strings.get(track.name_id).is_some_and(|name| name.contains("JfrSleepExitProbe"))
                        && track.annotations().iter().any(|ann| {
                            s.strings.get(ann.key_id) == Some("time_ns")
                                && matches!(ann.value, insights_model::AnnotationValue::Uint(ns) if ns >= 40_000_000)
                        })
                    });
                    // End the target normally only after recording its sleep.
                    // Startup and attach time vary widely on busy CI hosts.
                    if saw_sleep_time_ns {
                        target
                            .child
                            .stdin
                            .take()
                            .unwrap()
                            .write_all(b"exit\n")
                            .unwrap();
                    }
                }
                Ok(LiveMessage::Status {
                    state: LiveState::Stopped,
                    message,
                    ..
                }) => {
                    failure = message;
                    helper_stopped = true;
                }
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(updates);
        cancel.cancel();
        helper.join().unwrap();
        assert!(
            saw_sleep_time_ns,
            "expected ThreadSleep time_ns >= 40ms, diagnostic {failure:?}"
        );
        assert!(
            helper_stopped,
            "JFR helper did not exit after target JVM exited"
        );
        assert!(target.child.wait().unwrap().success());
    }

    #[cfg(unix)]
    #[test]
    fn live_jfr_error_string_is_normal_event_data() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let java = directory.path().join("jfr-thread-name");
        std::fs::write(
            &java,
            r#"#!/bin/sh
echo '{"_error":"diagnostic text, not a control message"}' >&2
echo '{"_control":"ready"}'
echo '{"type":"jdk.ThreadSleep","values":{"startTime":"2026-01-01T00:00:00Z","duration":"PT0.050S","eventThread":{"javaThreadId":1,"javaName":"_error"}}}'
"#,
        ).unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (sender, receiver) = mpsc::sync_channel(8);
        run_jfr_stream(42, &java, &sender, &CancelToken::new()).unwrap();
        drop(sender);
        let count = receiver
            .into_iter()
            .map(|message| match message {
                LiveMessage::Update(update) => update.session.total_slice_count(),
                LiveMessage::Status { .. } => 0,
            })
            .sum::<usize>();
        assert_eq!(count, 1);
    }

    #[cfg(unix)]
    #[test]
    fn live_jfr_emits_last_valid_batch_before_a_control_error() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let java = directory.path().join("jfr-error");
        std::fs::write(&java, r#"#!/bin/sh
echo '{"_control":"ready"}'
echo '{"type":"jdk.ThreadSleep","values":{"startTime":"2026-01-01T00:00:00Z","duration":"PT0.050S","eventThread":{"javaThreadId":1,"javaName":"_control"}}}'
echo '{"_error":"recording failed"}'
"#).unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (sender, receiver) = mpsc::sync_channel(8);
        spawn_jfr_stream(42, java, sender, CancelToken::new())
            .join()
            .unwrap();
        let messages = receiver.into_iter().collect::<Vec<_>>();
        assert!(
            matches!(&messages[2], LiveMessage::Update(batch) if batch.session.total_slice_count() == 1)
        );
        assert!(matches!(&messages[3], LiveMessage::Status {
            state: LiveState::Stopped, message: Some(detail), ..
        } if detail.contains("recording failed")));
        assert_eq!(messages.len(), 4);
    }

    #[cfg(unix)]
    #[test]
    fn live_jfr_stop_is_bounded_with_a_continuously_full_pipe() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let java = directory.path().join("jfr-nonstop");
        std::fs::write(
            &java,
            r#"#!/bin/sh
echo '{"_control":"ready"}'
exec yes '{"_control":"flush"}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (sender, receiver) = mpsc::sync_channel(8);
        let cancel = CancelToken::new();
        let helper = spawn_jfr_stream(42, java, sender, cancel.clone());
        let next = || receiver.recv_timeout(Duration::from_secs(6)).unwrap();
        assert!(matches!(
            next(),
            LiveMessage::Status {
                state: LiveState::Connecting,
                ..
            }
        ));
        assert!(matches!(
            next(),
            LiveMessage::Status {
                state: LiveState::Streaming,
                ..
            }
        ));
        cancel.cancel();
        assert!(matches!(
            next(),
            LiveMessage::Status {
                state: LiveState::Stopped,
                message: None,
                ..
            }
        ));
        helper.join().unwrap();
    }
}
