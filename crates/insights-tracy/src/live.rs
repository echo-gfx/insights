//! Live streaming adapter for local Tracy clients.
use std::ffi::{CString, c_char, c_void};
use std::time::Duration;

use insights_model::TraceSession;

use crate::TracyError;
use crate::builder::Collector;
use crate::ffi::{CallbackContext, callbacks, ffi_parse_error, insights_tracy_stream};

/// Native Worker storage and the normalized Rust snapshot have independent costs.
#[derive(Clone, Copy, Debug)]
pub struct LiveLimits {
    pub worker_bytes: usize,
    pub snapshot_bytes: usize,
}

impl From<usize> for LiveLimits {
    fn from(worker_bytes: usize) -> Self {
        Self {
            worker_bytes,
            snapshot_bytes: usize::MAX,
        }
    }
}

pub(crate) struct LiveCallbackState {
    pub(crate) segment_id: u64,
    pub(crate) has_segment: bool,
    pub(crate) origin_ns: Option<u64>,
    snapshot_bytes: usize,
    pub(crate) cancel: insights_tools::process::CancelToken,
    pub(crate) on_update: Box<dyn FnMut(u64, TraceSession)>,
    pub(crate) on_connection: Box<dyn FnMut(bool)>,
}

impl LiveCallbackState {
    /// Retrying a snapshot uses the same worker and segment. Its normalized
    /// timestamps must keep their original zero even as old events disappear.
    pub(crate) fn complete_snapshot(&mut self, mut collector: Collector, cutoff: u64) -> u64 {
        if !collector.has_ts {
            return cutoff;
        }
        let origin = *self.origin_ns.get_or_insert(collector.min_ts);
        collector.min_ts = origin;
        let mut session = collector.into_session();
        session.start_ns = cutoff.saturating_sub(origin).min(session.end_ns);
        if let Some(start) = tail_start(&session, self.snapshot_bytes) {
            return origin.saturating_add(start);
        }
        (self.on_update)(self.segment_id, session);
        cutoff
    }
}

/// Pick a time boundary by event density, not elapsed time. Leave headroom
/// for new events. The next pass measures the actual retained size again,
/// including strings, annotations, and any open parents crossing the boundary.
fn tail_start(session: &TraceSession, budget: usize) -> Option<u64> {
    let bytes = session.estimated_memory_bytes();
    if bytes <= budget {
        return None;
    }
    let remaining = |time| {
        let zones: usize = session
            .tracks
            .iter()
            .flat_map(|t| t.lanes())
            .map(|lane| lane.interval_range(time, u64::MAX).len())
            .sum();
        let points: usize = session
            .counters
            .iter()
            .map(|counter| counter.len() - counter.timestamps().partition_point(|&ts| ts < time))
            .sum();
        zones + points + session.frames.len()
            - session.frames.partition_point(|frame| frame.end_ns <= time)
    };
    let count = remaining(session.start_ns);
    let target = ((count as u128 * budget as u128 / bytes as u128) / 2).max(1);
    let mut lo = session.start_ns;
    let mut hi = session.end_ns.saturating_sub(1);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if remaining(mid) as u128 > target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    // A group at one timestamp cannot be split. Never skip the entire
    // group just because the worker clock has advanced since its last event.
    if remaining(lo) == 0 {
        lo = lo.saturating_sub(1);
    }
    (lo > session.start_ns && remaining(lo) < count).then_some(lo)
}

/// Stream snapshots from a local Tracy client. On-demand targets may reconnect
/// after the upstream Worker reaches its segment memory limit.
pub fn stream_live<F, S>(
    address: &str,
    port: u16,
    limits: impl Into<LiveLimits>,
    snapshot_interval: Duration,
    cancel: insights_tools::process::CancelToken,
    on_update: F,
    on_connection: S,
) -> Result<(), TracyError>
where
    F: FnMut(u64, TraceSession) + 'static,
    S: FnMut(bool) + 'static,
{
    let address = CString::new(address).map_err(|_| TracyError::InvalidPath(address.to_owned()))?;
    let interval_ms = u32::try_from(snapshot_interval.as_millis())
        .unwrap_or(u32::MAX)
        .max(50);
    let limits = limits.into();
    let memory_limit = i64::try_from(limits.worker_bytes)
        .unwrap_or(i64::MAX)
        .max(1);
    let mut context = CallbackContext {
        collector: Collector::new(),
        live: Some(LiveCallbackState {
            segment_id: 0,
            has_segment: false,
            origin_ns: None,
            snapshot_bytes: limits.snapshot_bytes.max(1),
            cancel,
            on_update: Box::new(on_update),
            on_connection: Box::new(on_connection),
        }),
    };
    let callbacks = callbacks(true);
    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        insights_tracy_stream(
            address.as_ptr(),
            port,
            memory_limit,
            interval_ms,
            &callbacks,
            (&mut context as *mut CallbackContext).cast::<c_void>(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(ffi_parse_error(&err_buf, || {
            format!("Tracy live Worker returned error code {rc}")
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::PendingCpuTrack;
    use insights_model::{CounterSample, CounterTrack, FrameRecord, RawSlice};
    use insights_tools::process::CancelToken;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn live_tail_tracks_event_density_and_preserves_the_last_group() {
        let mut session = TraceSession::empty();
        session.end_ns = 1_000_000;
        session.counters.push(CounterTrack::new(
            "load".into(),
            None,
            (0..100)
                .map(|timestamp_ns| CounterSample {
                    timestamp_ns,
                    value: 1.,
                })
                .collect(),
        ));
        let bytes = session.estimated_memory_bytes();
        assert_eq!(tail_start(&session, bytes), None);
        assert_eq!(tail_start(&session, bytes / 2), Some(75));
        assert_eq!(tail_start(&session, 1), Some(99));
        session.counters[0].shift_timestamps_sub(100);
        assert_eq!(tail_start(&session, 1), None);
    }

    #[test]
    fn live_frame_cutoff_excludes_completed_frames_at_the_boundary() {
        let mut session = TraceSession::empty();
        session.end_ns = 100;
        session.frames = (0..10)
            .map(|i| FrameRecord {
                frame_number: i,
                start_ns: i * 10,
                end_ns: i * 10 + 10,
            })
            .collect();
        assert_eq!(tail_start(&session, 1), Some(90));
    }

    #[test]
    fn live_retry_keeps_original_clock_and_open_parent_start() {
        let sessions = Rc::new(RefCell::new(Vec::new()));
        let output = sessions.clone();
        let mut live = LiveCallbackState {
            segment_id: 3,
            has_segment: true,
            origin_ns: None,
            snapshot_bytes: 1,
            cancel: CancelToken::new(),
            on_update: Box::new(move |id, session| output.borrow_mut().push((id, session))),
            on_connection: Box::new(|_| {}),
        };
        let mut full = Collector::new();
        full.note_range(100, 200);
        full.frames = (0..10)
            .map(|i| FrameRecord {
                frame_number: i,
                start_ns: 100 + 10 * i,
                end_ns: 110 + 10 * i,
            })
            .collect();
        let cutoff = live.complete_snapshot(full, 0);
        assert_eq!(cutoff, 190);
        assert!(sessions.borrow().is_empty());

        live.snapshot_bytes = 4096;
        let mut tail = Collector::new();
        tail.capture_time = 10;
        tail.note_range(130, 240);
        let name_id = tail.strings.intern("Parent");
        let category_id = tail.strings.intern("tracy.cpu");
        let open = tail.open_annotation();
        tail.cpu_tracks.push(PendingCpuTrack {
            tid: 7,
            name: "Main".into(),
            slices: vec![RawSlice {
                start_ns: 130,
                dur_ns: 110,
                depth: 0,
                name_id,
                category_id,
                correlation_key: None,
            }],
            annotations: vec![(0, open)],
        });
        assert_eq!(live.complete_snapshot(tail, cutoff), cutoff);
        let result = sessions.borrow();
        let (id, session) = &result[0];
        assert_eq!(*id, 3);
        assert_eq!((session.start_ns, session.end_ns), (90, 140));
        assert_eq!(session.metadata.clock_origin_ns, Some(10_000_000_100));
        let track = &session.tracks[0];
        assert_eq!(track.slice(0, 0).unwrap().start_ns, 30);
        assert_eq!(
            session.strings.get(track.annotations_for(0, 0)[0].key_id),
            Some("tracy.open")
        );
    }
}
