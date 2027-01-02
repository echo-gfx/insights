//! JDK Flight Recorder JSON import through the official `jfr` command.

use anyhow::{Context, Result, bail, ensure};
use insights_model::{
    AnnotationValue, RawAnnotation, SampleKind, SourceFormat, TraceSession, TrackDomain,
};
use insights_tools::process::{CancelToken, RunError};
use serde::{
    Deserialize, Deserializer,
    de::{Error, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::io::{self, BufReader, Read};
use std::path::Path;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::events::{Events, ZoneRecord};

pub(crate) const EVENTS: &[&str] = &[
    "jdk.GarbageCollection",
    "jdk.GCPhasePause",
    "jdk.ThreadPark",
    "jdk.ThreadSleep",
    "jdk.JavaMonitorEnter",
    "jdk.JavaMonitorWait",
    "jdk.ExecutionSample",
    "jdk.NativeMethodSample",
    "jdk.ObjectAllocationSample",
    "jdk.CPULoad",
    "jdk.SocketRead",
    "jdk.SocketWrite",
    "jdk.FileRead",
    "jdk.FileWrite",
];

/// A valid export may be empty after filtering by the supported JDK events.
#[derive(Debug, thiserror::Error)]
#[error(
    "No supported JFR events. Check the recording settings or export events such as jdk.ExecutionSample or jdk.CPULoad."
)]
pub struct NoSupportedEvents;

pub(crate) fn parse_file(path: &Path, cancel: Option<&CancelToken>) -> Result<TraceSession> {
    struct Reader<'a, R>(R, Option<&'a CancelToken>);
    impl<R: Read> Read for Reader<'_, R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.1.is_some_and(CancelToken::is_cancelled) {
                return Err(io::Error::other(RunError::Cancelled));
            }
            self.0.read(buf)
        }
    }
    let result = parse_json(BufReader::with_capacity(
        65536,
        Reader(crate::input(path)?, cancel),
    ));
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(RunError::Cancelled.into());
    }
    result
}

/// Parse the official JSON envelope one event at a time. A few minutes of
/// stack samples can produce gigabytes of repeated class-loader metadata.
pub fn parse_json(reader: impl Read) -> Result<TraceSession> {
    #[derive(Deserialize)]
    struct Document {
        recording: Recording,
    }
    #[derive(Deserialize)]
    struct Recording {
        #[serde(deserialize_with = "read_events")]
        events: Events,
    }
    let doc: Document = serde_json::from_reader(reader).context("decode JFR JSON export")?;
    let events = doc.recording.events;
    ensure!(events.has_timestamps(), NoSupportedEvents);
    events.finish()
}

/// Parse one short batch from the live JFR helper's newline-delimited event stream.
pub fn parse_live_lines(lines: impl IntoIterator<Item = String>) -> Result<Option<TraceSession>> {
    let mut batch = LiveBatch::new();
    for line in lines {
        if !line.trim().is_empty() {
            batch.push(&serde_json::from_str(&line).context("decode live JFR event")?)?;
        }
    }
    batch.finish()
}

/// Normalize events as they arrive so a burst never queues a second copy of
/// the raw stack traces until the next flush.
pub(crate) struct LiveBatch {
    events: Events,
    samples: bool,
}

impl LiveBatch {
    pub fn new() -> Self {
        let mut events = Events::new(SourceFormat::Jfr);
        events.session.metadata.clock_id = Some("unix_realtime".into());
        events.session.metadata.clock_origin_ns = Some(0);
        Self {
            events,
            samples: false,
        }
    }

    pub fn push(&mut self, record: &Value) -> Result<()> {
        let event_type = record
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("<missing type>");
        self.samples |= import_event(&mut self.events, record)
            .with_context(|| format!("normalize live JFR event {event_type}"))?;
        Ok(())
    }

    pub fn finish(mut self) -> Result<Option<TraceSession>> {
        if !self.events.has_timestamps() {
            return Ok(None);
        }
        if self.samples {
            self.events.session.warnings.push(
                "JFR samples are point observations. Timing statistics exclude these samples."
                    .into(),
            );
        }
        self.events.finish().map(Some)
    }
}

fn read_events<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Events, D::Error> {
    struct EventList;
    impl<'de> Visitor<'de> for EventList {
        type Value = Events;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a JFR recording.events array")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Events, A::Error> {
            let mut events = Events::new(SourceFormat::Jfr);
            events.session.metadata.clock_id = Some("unix_realtime".into());
            // The JDK timestamps are absolute. Events::finish shifts zero to the first event.
            events.session.metadata.clock_origin_ns = Some(0);
            let mut samples = false;
            while let Some(record) = seq.next_element::<Value>()? {
                samples |= import_event(&mut events, &record)
                    .map_err(|err| A::Error::custom(format!("{err:#}")))?;
            }
            if samples {
                events.session.warnings.push(
                    "JFR samples are point observations. Timing statistics exclude these samples."
                        .into(),
                );
            }
            Ok(events)
        }
    }
    deserializer.deserialize_seq(EventList)
}

// Returns whether this event is a sample, for the recording-level explanation.
fn import_event(events: &mut Events, record: &Value) -> Result<bool> {
    let Some(event_type) = record.get("type").and_then(Value::as_str) else {
        return Ok(false);
    };
    if !EVENTS.contains(&event_type) {
        return Ok(false);
    }
    let values = record
        .get("values")
        .and_then(Value::as_object)
        .context("missing JFR event values")?;
    let start_value = values
        .get("startTime")
        .and_then(Value::as_str)
        .context("missing JFR startTime")?;
    let start = parse_timestamp_ns(start_value)
        .with_context(|| format!("invalid startTime in JFR event {event_type}"))?;
    let (category, default_name, sample) = match event_type {
        "jdk.CPULoad" => {
            for (field, label) in [
                ("jvmUser", "JVM user CPU"),
                ("jvmSystem", "JVM system CPU"),
                ("machineTotal", "Machine total CPU"),
            ] {
                if let Some(value) = values.get(field).and_then(number_value) {
                    events.counter(label, Some("fraction"), start, value);
                }
            }
            return Ok(false);
        }
        "jdk.GarbageCollection" => ("jfr.gc", "Garbage collection", false),
        "jdk.GCPhasePause" => ("jfr.gc.pause", "GC pause", false),
        "jdk.ThreadPark" => ("jfr.thread.wait", "Thread park", false),
        "jdk.ThreadSleep" => ("jfr.thread.wait", "Thread sleep", false),
        "jdk.JavaMonitorEnter" => ("jfr.thread.lock", "Monitor enter", false),
        "jdk.JavaMonitorWait" => ("jfr.thread.wait", "Monitor wait", false),
        "jdk.SocketRead" => ("jfr.io", "Socket read", false),
        "jdk.SocketWrite" => ("jfr.io", "Socket write", false),
        "jdk.FileRead" => ("jfr.io", "File read", false),
        "jdk.FileWrite" => ("jfr.io", "File write", false),
        "jdk.ExecutionSample" => ("jfr.cpu.sample", "Execution sample", true),
        "jdk.NativeMethodSample" => ("jfr.cpu.sample", "Native method sample", true),
        "jdk.ObjectAllocationSample" => ("jfr.allocation.sample", "Allocation sample", true),
        _ => return Ok(false),
    };
    // Execution and native samples describe sampledThread, not the thread
    // that emitted the event. Allocation samples use eventThread.
    let thread = values
        .get("sampledThread")
        .and_then(Value::as_object)
        .or_else(|| values.get("eventThread")?.as_object());
    let id = thread.and_then(thread_id).unwrap_or_default();
    let thread_name = thread
        .and_then(thread_label)
        .unwrap_or(if category.starts_with("jfr.gc") {
            "JVM GC"
        } else {
            "JVM thread"
        });
    // Keep point samples on their own tracks, separate from timed events.
    let track = match category {
        "jfr.cpu.sample" => format!("{thread_name} · CPU samples/{id}"),
        "jfr.allocation.sample" => format!("{thread_name} · Allocation samples/{id}"),
        _ => format!("{thread_name}/{id}"),
    };
    let duration = if sample {
        0
    } else {
        let value = values
            .get("duration")
            .and_then(Value::as_str)
            .with_context(|| format!("missing duration in JFR event {event_type}"))?;
        parse_duration_ns(value)
            .with_context(|| format!("invalid duration in JFR event {event_type}"))?
    };
    let end = start
        .checked_add(duration)
        .context("JFR end timestamp overflows nanoseconds")?;
    let stack = stack_frames(values.get("stackTrace"));
    let name = if sample && !stack.is_empty() {
        stack[0].clone()
    } else if let Some(name) = values
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
    {
        format!("{default_name}: {name}")
    } else {
        default_name.to_owned()
    };
    let mut annotations = Vec::new();
    // Java and native IDs are different namespaces. The OS ID helps check a
    // JVM thread against a native capture, without inferring a cross-file link.
    if let Some(tid) = thread.and_then(|t| t.get("osThreadId"))
        && tid.as_u64().is_some_and(|n| n > 0)
    {
        push_annotation(events, &mut annotations, "osThreadId", tid);
    }
    for field in ["previousOwner", "notifier"] {
        if let Some(thread) = values.get(field).and_then(Value::as_object) {
            let label = match (thread_label(thread), thread_id(thread)) {
                (Some(name), Some(id)) => format!("{name}/{id}"),
                (Some(name), None) => name.to_owned(),
                (None, Some(id)) => format!("JVM thread/{id}"),
                (None, None) => continue,
            };
            push_annotation(events, &mut annotations, field, &Value::String(label));
        }
    }
    for field in [
        "cause",
        "gcId",
        "sumOfPauses",
        "longestPause",
        "monitorClass",
        "parkedClass",
        "time",
        "timeout",
        "until",
        "objectClass",
        "weight",
        "bytesRead",
        "bytesWritten",
        "path",
        "operation",
        "state",
        "timedOut",
    ] {
        if let Some(value) = values.get(field) {
            push_annotation(
                events,
                &mut annotations,
                field,
                value.get("name").unwrap_or(value),
            );
        }
    }
    if sample {
        let sample_kind = if category == "jfr.allocation.sample" {
            SampleKind::Allocation
        } else {
            SampleKind::Cpu
        };
        if event_type == "jdk.NativeMethodSample" {
            push_annotation(
                events,
                &mut annotations,
                "sample_kind",
                &Value::String(event_type.to_owned()),
            );
        }
        let weight = values
            .get("weight")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_i64().and_then(|n| u64::try_from(n).ok()))
            })
            .unwrap_or(1)
            .max(1);
        let mut parent = None;
        if stack.is_empty() {
            let name_id = events.session.strings.intern(&name);
            parent = Some(events.session.stacks.intern_frame(None, name_id));
        } else {
            for frame in stack.iter().rev() {
                let frame_id = events.session.strings.intern(frame);
                parent = Some(events.session.stacks.intern_frame(parent, frame_id));
            }
        }
        let stack_id = parent.expect("non-empty sample stack");
        events.sample(
            TrackDomain::Cpu,
            sample_kind,
            &track,
            start,
            stack_id,
            weight,
            annotations,
        )?;
        return Ok(true);
    }
    if !stack.is_empty() {
        push_annotation(
            events,
            &mut annotations,
            "stack",
            &Value::String(stack.join(" ← ")),
        );
    }
    let event = ZoneRecord {
        domain: TrackDomain::Cpu,
        track: &track,
        name: &name,
        category,
        start,
        end,
        key: None,
        annotations,
    };
    if duration == 0 {
        events.point(event)?;
    } else {
        events.zone(event);
    }
    Ok(sample)
}

fn thread_id(thread: &Map<String, Value>) -> Option<u64> {
    ["javaThreadId", "osThreadId"]
        .into_iter()
        .find_map(|key| thread.get(key)?.as_u64().filter(|id| *id > 0))
}

fn thread_label(thread: &Map<String, Value>) -> Option<&str> {
    ["javaName", "osName"]
        .into_iter()
        .find_map(|key| thread.get(key)?.as_str().filter(|v| !v.is_empty()))
}

fn parse_timestamp_ns(value: &str) -> Result<u64> {
    let timestamp = OffsetDateTime::parse(value, &Rfc3339)
        .with_context(|| format!("parse RFC 3339 timestamp {value:?}"))?;
    u64::try_from(timestamp.unix_timestamp_nanos())
        .context("JFR timestamp is before the Unix epoch or exceeds nanosecond range")
}

// java.time.Duration renders integer hours/minutes and up to nine
// fractional digits on seconds. Keep every nanosecond, even in long captures.
fn parse_duration_ns(value: &str) -> Result<u64> {
    let mut rest = value
        .strip_prefix('P')
        .context("expected ISO 8601 duration")?;
    let mut seconds = 0u64;
    let mut fraction = 0u64;
    let mut component = false;
    let mut in_time = false;
    let mut last_order = 0;
    while !rest.is_empty() {
        if let Some(tail) = rest.strip_prefix('T') {
            ensure!(!in_time && !tail.is_empty(), "invalid time designator");
            in_time = true;
            rest = tail;
            continue;
        }
        let i = rest
            .find(|ch: char| ch.is_ascii_alphabetic())
            .context("missing duration unit")?;
        let (number, tail) = rest.split_at(i);
        let (order, scale) = match (in_time, tail.as_bytes()[0]) {
            (false, b'D') => (1, 86_400),
            (true, b'H') => (2, 3_600),
            (true, b'M') => (3, 60),
            (true, b'S') => (4, 1),
            _ => bail!("unsupported JFR duration unit"),
        };
        ensure!(last_order < order, "invalid duration unit order");
        last_order = order;
        let whole = if let Some((whole, digits)) = number.split_once('.') {
            ensure!(
                order == 4
                    && (1..=9).contains(&digits.len())
                    && digits.bytes().all(|c| c.is_ascii_digit()),
                "invalid fractional seconds"
            );
            fraction = digits.parse::<u64>()? * 10u64.pow(9 - digits.len() as u32);
            whole
        } else {
            number
        };
        ensure!(
            whole.bytes().all(|c| c.is_ascii_digit()),
            "invalid duration"
        );
        seconds = whole
            .parse::<u64>()?
            .checked_mul(scale)
            .and_then(|v| seconds.checked_add(v))
            .context("duration overflow")?;
        component = true;
        rest = &tail[1..];
    }
    ensure!(component, "empty duration");
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|v| v.checked_add(fraction))
        .context("JFR duration exceeds nanosecond range")
}

fn number_value(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse::<f64>().ok())
        .filter(|value| value.is_finite())
}

fn stack_frames(stack_trace: Option<&Value>) -> Vec<String> {
    stack_trace
        .and_then(|value| value.get("frames"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|frame| {
            let method = frame.get("method")?;
            let name = method.get("name")?.as_str()?;
            let class = method
                .pointer("/type/name")
                .and_then(Value::as_str)
                .unwrap_or("?");
            Some(format!("{}.{name}", class.replace('/', ".")))
        })
        .collect()
}

fn push_annotation(
    events: &mut Events,
    annotations: &mut Vec<RawAnnotation>,
    mut key: &str,
    value: &Value,
) {
    let value = match value {
        Value::Bool(value) => AnnotationValue::Bool(*value),
        Value::Number(value) if value.as_i64().is_some() => {
            AnnotationValue::Int(value.as_i64().unwrap())
        }
        Value::Number(value) if value.as_u64().is_some() => {
            AnnotationValue::Uint(value.as_u64().unwrap())
        }
        Value::Number(value) => AnnotationValue::Double(value.as_f64().unwrap_or_default()),
        // The JDK exports missing timestamps and durations as the minima of
        // OffsetDateTime and Duration. They are common on untimed parks.
        Value::String(value)
            if key == "until"
                && (value == "-999999999-01-01T00:00+18:00"
                    || value == "-1000000000-01-01T00:00:00Z") =>
        {
            return;
        }
        Value::String(value) => {
            let duration_key = match key {
                "time" => Some("time_ns"),
                "timeout" => Some("timeout_ns"),
                "sumOfPauses" => Some("sum_of_pauses_ns"),
                "longestPause" => Some("longest_pause_ns"),
                _ => None,
            };
            if let Some(name) = duration_key
                && let Ok(ns) = parse_duration_ns(value)
            {
                key = name;
                AnnotationValue::Uint(ns)
            } else if duration_key.is_some() && value == "PT-2562047788015215H-30M-8S" {
                return;
            } else {
                AnnotationValue::String(events.session.strings.intern(value))
            }
        }
        _ => return,
    };
    annotations.push(RawAnnotation {
        key_id: events.session.strings.intern(key),
        value,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_jfr_intervals_samples_counters_and_clock_origin() {
        let json = r#"{
          "recording": { "events": [
            { "type": "jdk.GarbageCollection", "values": {
              "startTime": "2025-01-02T03:04:05.100000000Z",
              "duration": "PT0.002500000S", "eventThread": {"javaThreadId": 0, "osName": "VM Thread"},
              "name": "G1New", "cause": "G1 Evacuation Pause", "gcId": 4
            }},
            { "type": "jdk.ExecutionSample", "values": {
              "startTime": "2025-01-02T03:04:05.105000000Z",
              "sampledThread": {"javaThreadId": 12, "javaName": "Render thread"},
              "stackTrace": {"frames": [{"method": {"name": "draw", "type": {"name": "game.Renderer"}}}]}
            }},
            { "type": "jdk.CPULoad", "values": {
              "startTime": "2025-01-02T03:04:05.110000000Z",
              "jvmUser": 0.25, "jvmSystem": 0.05, "machineTotal": 0.42
            }}
          ] }
        }"#;
        let session = parse_json(json.as_bytes()).unwrap();

        assert_eq!(session.source_format, SourceFormat::Jfr);
        assert_eq!(session.metadata.clock_id.as_deref(), Some("unix_realtime"));
        assert_eq!(
            session.metadata.clock_origin_ns,
            Some(1_735_787_045_100_000_000)
        );
        assert_eq!(session.tracks.len(), 2);
        assert_eq!(session.counters.len(), 3);
        assert_eq!(session.counters[0].timestamps()[0], 10_000_000);
        assert_eq!(session.end_ns, 10_000_001);

        let gc = session
            .tracks
            .iter()
            .flat_map(|track| track.lanes().iter())
            .flat_map(|lane| lane.iter())
            .find(|slice| {
                session
                    .strings
                    .get(slice.name_id)
                    .unwrap()
                    .contains("G1New")
            })
            .unwrap();
        assert_eq!(gc.dur_ns, 2_500_000);

        let sample_track = session
            .tracks
            .iter()
            .find(|t| session.strings.get(t.name_id) == Some("Render thread · CPU samples/12"))
            .unwrap();
        let sample_lane = sample_track.as_samples().unwrap().1;
        assert_eq!(sample_lane.len(), 1);
        let frames: Vec<&str> = session
            .stacks
            .leaf_to_root(sample_lane.stack_id(0))
            .filter_map(|id| session.strings.get(id))
            .collect();
        assert_eq!(frames, vec!["game.Renderer.draw"]);
        assert!(
            session
                .warnings
                .iter()
                .any(|warning| warning.contains("point observations"))
        );
    }

    #[test]
    fn live_jfr_batches_preserve_absolute_clock_origin() {
        let lines = [
            r#"{"type":"jdk.GarbageCollection","values":{"startTime":"2025-01-02T03:04:05.100Z","duration":"PT0.010S","name":"G1"}}"#.to_owned(),
            r#"{"type":"jdk.ThreadPark","values":{"startTime":"2025-01-02T03:04:05.105Z","duration":"PT0.003S","eventThread":{"javaThreadId":7,"javaName":"Render"}}}"#.to_owned(),
        ];
        let session = parse_live_lines(lines).unwrap().unwrap();
        assert_eq!(session.source_format, SourceFormat::Jfr);
        assert_eq!(session.metadata.clock_id.as_deref(), Some("unix_realtime"));
        assert_eq!(
            session.metadata.clock_origin_ns,
            Some(1_735_787_045_100_000_000)
        );
        assert_eq!(session.start_ns, 0);
        assert_eq!(session.end_ns, 10_000_000);
        assert_eq!(session.tracks.len(), 2);
    }

    #[test]
    fn direct_gzip_export_respects_cancellation_and_preserves_counter_only_sessions() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("load.jfr.json.gz");
        let mut gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        gz.write_all(
            br#"{"recording":{"events":[{"type":"jdk.CPULoad","values":{
            "startTime":"2026-01-01T08:00:00+08:00","jvmUser":0.5,"jvmSystem":"NaN"
        }}]}}"#,
        )
        .unwrap();
        gz.finish().unwrap();
        let s = crate::open(&path).unwrap().session;
        assert!(s.frames.is_empty() && s.tracks.is_empty());
        assert_eq!(s.source_format, SourceFormat::Jfr);
        assert_eq!((s.start_ns, s.end_ns), (0, 1));
        assert_eq!(s.counters.len(), 1);
        assert_eq!(s.counters[0].values()[0], 0.5);
        assert_eq!(s.metadata.clock_origin_ns, Some(1_767_225_600_000_000_000));
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(crate::is_cancelled(
            &parse_file(&path, Some(&cancel)).unwrap_err()
        ));
    }

    #[test]
    fn separates_allocation_points_and_keeps_typed_stack_and_wait_metadata() {
        let s = parse_json(
            br#"{"recording":{"events":[
          {"type":"jdk.ThreadSleep","values":{
            "startTime":"2026-01-01T00:00:00Z","duration":"PT0.000002012S",
            "eventThread":{"javaThreadId":9,"javaName":"Render"}}},
          {"type":"jdk.ObjectAllocationSample","values":{
            "startTime":"2026-01-01T00:00:00.000001Z","weight":512,
            "eventThread":{"javaThreadId":9,"javaName":"Render"},
            "objectClass":{"name":"demo/Particle"},
            "stackTrace":{"frames":[{"method":{"name":"spawn","type":{"name":"demo/Scene"}}},
                                    {"method":{"name":"tick","type":{"name":"demo/Game"}}}]}}},
          {"type":"jdk.NativeMethodSample","values":{
            "startTime":"2026-01-01T00:00:00.000001Z",
            "sampledThread":{"javaThreadId":9,"javaName":"Render"},
            "eventThread":{"javaThreadId":10,"javaName":"Sampler"}}}
        ]}}"#
                .as_slice(),
        )
        .unwrap();
        assert_eq!(s.tracks.len(), 3);
        assert!(s.frames.is_empty());
        assert_eq!(s.tracks.iter().filter(|t| t.is_sample()).count(), 2);
        let alloc = s
            .tracks
            .iter()
            .find(|t| t.sample_kind() == Some(SampleKind::Allocation))
            .unwrap();
        let alloc_lane = alloc.as_samples().unwrap().1;
        let frames: Vec<&str> = s
            .stacks
            .leaf_to_root(alloc_lane.stack_id(0))
            .filter_map(|id| s.strings.get(id))
            .collect();
        assert_eq!(frames, vec!["demo.Scene.spawn", "demo.Game.tick"]);
        let lookup = |name: &str| {
            &alloc
                .annotations_for(0, 0)
                .iter()
                .find(|a| s.strings.get(a.key_id) == Some(name))
                .unwrap()
                .value
        };
        let text = |key: &str| match lookup(key) {
            AnnotationValue::String(id) => s.strings.get(*id).unwrap(),
            _ => panic!("expected string annotation"),
        };
        assert_eq!(text("objectClass"), "demo/Particle");
        assert!(matches!(lookup("weight"), AnnotationValue::Int(512)));
        assert_eq!(alloc_lane.weight(0), 512);
        assert!(
            s.tracks
                .iter()
                .all(|t| s.strings.get(t.name_id).unwrap().starts_with("Render"))
        );
        let wait = s.tracks.iter().find(|t| !t.is_sample()).unwrap();
        assert_eq!(wait.slice(0, 0).unwrap().dur_ns, 2012);
    }

    #[test]
    fn monitor_threads_use_the_same_names_as_lanes_and_keep_native_ids_separate() {
        let s = parse_json(br#"{"recording":{"events":[
            {"type":"jdk.JavaMonitorEnter","values":{"startTime":"2026-01-01T00:00:00Z",
              "duration":"PT0.04S","eventThread":{"javaName":"Render","javaThreadId":3,"osThreadId":123},
              "previousOwner":{"javaName":"Worker","javaThreadId":41,"osThreadId":456}}},
            {"type":"jdk.JavaMonitorWait","values":{"startTime":"2026-01-01T00:00:00.04Z",
              "duration":"PT0.03S","eventThread":{"javaName":"Render","javaThreadId":3,"osThreadId":123},
              "notifier":{"osName":"Submit","javaThreadId":0,"osThreadId":789}}},
            {"type":"jdk.JavaMonitorWait","values":{"startTime":"2026-01-01T00:00:00.07Z",
              "duration":"PT0.01S","eventThread":{"javaName":"Render","javaThreadId":3,"osThreadId":-1},
              "notifier":null}}
        ]}}"#.as_slice()).unwrap();
        let track = &s.tracks[0];
        assert_eq!(s.strings.get(track.name_id), Some("Render/3"));
        let annotation = |index, key| {
            track
                .annotations_for(0, index)
                .iter()
                .find(|a| s.strings.get(a.key_id) == Some(key))
                .map(|a| &a.value)
        };
        assert!(matches!(
            annotation(0, "osThreadId"),
            Some(AnnotationValue::Int(123))
        ));
        for (index, key, expected) in [
            (0, "previousOwner", "Worker/41"),
            (1, "notifier", "Submit/789"),
        ] {
            assert!(
                matches!(annotation(index, key), Some(AnnotationValue::String(id)) if s.strings.get(*id) == Some(expected))
            );
        }
        assert!(track.annotations_for(0, 2).is_empty());
    }

    #[test]
    fn jdk_wait_fields_preserve_requested_times_and_omit_missing_values() {
        let s = parse_json(br#"{"recording":{"events":[
            {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:00Z",
              "duration":"PT0.072098218S","timeout":"PT0.072S","until":"-999999999-01-01T00:00+18:00"}},
            {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:01Z",
              "duration":"PT0.009S","timeout":"PT-2562047788015215H-30M-8S","until":"2026-01-01T00:00:01.009Z"}},
            {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:02Z",
              "duration":"PT0.001S","timeout":"PT-2562047788015215H-30M-8S","until":"-999999999-01-01T00:00+18:00"}},
            {"type":"jdk.ThreadSleep","values":{"startTime":"2026-01-01T00:00:03Z",
              "duration":"PT0.02S","time":"PT0.019000001S"}},
            {"type":"jdk.JavaMonitorWait","values":{"startTime":"2026-01-01T00:00:04Z",
              "duration":"PT0.01S","timeout":"unknown"}}
        ]}}"#.as_slice()).unwrap();
        let track = &s.tracks[0];
        let annotation = |index| {
            let [a] = track.annotations_for(0, index) else {
                panic!("expected one field on event {index}")
            };
            (s.strings.get(a.key_id).unwrap(), &a.value)
        };
        assert_eq!(track.slice(0, 0).unwrap().dur_ns, 72_098_218);
        assert!(matches!(
            annotation(0),
            ("timeout_ns", AnnotationValue::Uint(72_000_000))
        ));
        assert!(
            matches!(annotation(1), ("until", AnnotationValue::String(id)) if s.strings.get(*id) == Some("2026-01-01T00:00:01.009Z"))
        );
        assert!(track.annotations_for(0, 2).is_empty());
        assert!(matches!(
            annotation(3),
            ("time_ns", AnnotationValue::Uint(19_000_001))
        ));
        assert!(
            matches!(annotation(4), ("timeout", AnnotationValue::String(id)) if s.strings.get(*id) == Some("unknown"))
        );
    }

    #[test]
    fn parses_fractional_iso_durations_and_rejects_invalid_units() {
        assert_eq!(
            parse_duration_ns("PT1H2M3.000000004S").unwrap(),
            3_723_000_000_004
        );
        assert_eq!(parse_duration_ns("P1DT0.5S").unwrap(), 86_400_500_000_000);
        for invalid in [
            "PT2Q",
            "PT",
            "P",
            "PT-1S",
            "PT0.1234567890S",
            "PT2M1H",
            "PT2S3S",
            "PT18446744074S",
        ] {
            assert!(parse_duration_ns(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn distinguishes_valid_but_empty_exports_from_broken_recordings() {
        for events in [
            "[]",
            r#"[{"type":"app.CustomEvent","values":{}}]"#,
            r#"[{"type":"jdk.CPULoad","values":{"startTime":"2026-01-01T00:00:00Z","jvmUser":null}}]"#,
        ] {
            let doc = format!(r#"{{"recording":{{"events":{events}}}}}"#);
            let error = parse_json(doc.as_bytes()).unwrap_err();
            assert!(error.is::<NoSupportedEvents>(), "{error:#}");
        }
        for invalid in [
            r#"{"recording":{}}"#,
            r#"{"recording":{"events":[]"#,
            r#"{"recording":{"events":[{"type":"jdk.ThreadPark","values":{}}]}}"#,
        ] {
            let error = parse_json(invalid.as_bytes()).unwrap_err();
            assert!(!error.is::<NoSupportedEvents>(), "{error:#}");
        }
        assert!(parse_timestamp_ns("not-a-time").is_err());
    }

    #[test]
    fn preserves_native_method_sample_kind_annotation_in_offline_and_live_jfr() {
        let native_line = r#"{"type":"jdk.NativeMethodSample","values":{"startTime":"2026-01-01T00:00:00Z","sampledThread":{"javaThreadId":1,"javaName":"Worker"},"stackTrace":{"frames":[{"method":{"type":{"name":"libc"},"name":"malloc"}}]}}}"#;
        let exec_line = r#"{"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00.001Z","sampledThread":{"javaThreadId":1,"javaName":"Worker"},"stackTrace":{"frames":[{"method":{"type":{"name":"demo/App"},"name":"run"}}]}}}"#;
        let doc = format!(r#"{{"recording":{{"events":[{native_line},{exec_line}]}}}}"#);

        for session in [
            parse_json(doc.as_bytes()).unwrap(),
            parse_live_lines([native_line.to_owned(), exec_line.to_owned()])
                .unwrap()
                .unwrap(),
        ] {
            let track = &session.tracks[0];
            assert_eq!(track.sample_kind(), Some(SampleKind::Cpu));
            let native_kind = track
                .annotations_for(0, 0)
                .iter()
                .find(|a| session.strings.get(a.key_id) == Some("sample_kind"))
                .and_then(|a| match a.value {
                    AnnotationValue::String(id) => session.strings.get(id),
                    _ => None,
                });
            assert_eq!(native_kind, Some("jdk.NativeMethodSample"));
            let exec_kind = track
                .annotations_for(0, 1)
                .iter()
                .find(|a| session.strings.get(a.key_id) == Some("sample_kind"));
            assert!(exec_kind.is_none());
        }
    }
}
