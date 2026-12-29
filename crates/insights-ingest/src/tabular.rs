//! Frame logs and unwrapped timing exports. Measurements stay in their source
//! domain. A present interval does not become a GPU pass.
use crate::events::{Events, ns};
use anyhow::{Context, Result, bail, ensure};
use csv::{ReaderBuilder, StringRecord};
use insights_model::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, io::Read};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Columns {
    pub duration: Option<String>,
    pub timestamp: Option<String>,
    pub unit: Option<String>,
    pub frame: Option<String>,
    pub name: Option<String>,
    pub track: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_prefix: Option<String>,
    pub domain: Option<TrackDomain>,
    pub process: Option<String>,
    pub swapchain: Option<String>,
    pub counters: BTreeMap<String, String>,
}

pub(crate) fn key(v: &str) -> String {
    v.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
pub(crate) fn column(h: &[String], names: &[&str]) -> Option<usize> {
    names
        .iter()
        .find_map(|n| h.iter().position(|k| k == &key(n)))
}
fn number(v: &str) -> Option<f64> {
    v.trim().parse::<f64>().ok().filter(|x| x.is_finite())
}
fn missing(v: &str) -> bool {
    matches!(
        v.to_ascii_lowercase().as_str(),
        "" | "na" | "n/a" | "nan" | "null" | "--"
    )
}
fn scale(unit: &str) -> Result<f64> {
    Ok(match unit {
        "ns" => 1.,
        "us" | "µs" => 1e3,
        "ms" => 1e6,
        "s" => 1e9,
        _ => bail!("expected ns, us, ms, or s"),
    })
}

struct Layout {
    duration: usize,
    timestamp: Option<usize>,
    frame: Option<usize>,
    name: Option<usize>,
    track: Option<usize>,
    domain: Option<TrackDomain>,
    counters: Vec<(usize, String, Option<String>)>,
    process: Option<usize>,
    pid: Option<usize>,
    swap: Option<usize>,
    duration_scale: f64,
    ts_scale: f64,
    format: SourceFormat,
    source: String,
    displayed: Option<usize>,
}
impl Layout {
    fn recognize(headers: &StringRecord, c: &Columns) -> Result<Option<Self>> {
        let h: Vec<_> = headers.iter().map(key).collect();
        let col = |names: &[&str]| column(&h, names);
        let tracy_cpu = col(&["exec_time_ns"]).is_some();
        let tracy_gpu = col(&["GPU execution time"]).is_some();
        let timing = tracy_cpu || tracy_gpu || c.name.is_some();
        let mango = col(&["fps"]).is_some()
            && col(&["gpu_load", "cpu_load", "elapsed", "gpu_temp"]).is_some();
        let pm = col(&[
            "MsBetweenPresents",
            "SwapChainAddress",
            "MsGPUBusy",
            "DisplayedTime",
            "CPUBusy",
        ])
        .is_some();
        let dur = if let Some(d) = &c.duration {
            col(&[d])
        } else {
            col(&[
                "MsBetweenPresents",
                "FrameTime",
                "FrameTimeMs",
                "FrameMs",
                "FrameTimeNs",
                "FrameTimeUs",
                "exec_time_ns",
                "GPU execution time",
                "Duration",
                "DurationMs",
                "DurationNs",
                "DisplayedTime",
                "fps",
            ])
        };
        let Some(duration) = dur else { return Ok(None) };
        let required = |opt: &Option<String>, defaults: &[&str]| -> Result<Option<usize>> {
            if let Some(name) = opt {
                Ok(Some(
                    col(&[name]).with_context(|| format!("missing column {name}"))?,
                ))
            } else {
                Ok(col(defaults))
            }
        };
        let (format, default_unit, timestamps) = if tracy_cpu || tracy_gpu {
            (
                SourceFormat::TracyCsv,
                "ns",
                &["ns_since_start", "Time from start of program"][..],
            )
        } else if mango {
            (SourceFormat::MangoHud, "ms", &["elapsed"][..])
        } else if pm {
            (SourceFormat::PresentMon, "ms", &[][..])
        } else {
            (
                SourceFormat::FrameLog,
                if h[duration].ends_with("ns") {
                    "ns"
                } else if h[duration].ends_with("us") {
                    "us"
                } else {
                    "ms"
                },
                &[
                    "timestamp_ns",
                    "timestamp_us",
                    "timestamp_ms",
                    "timestamp",
                    "start_ns",
                ][..],
            )
        };
        let timestamp = required(&c.timestamp, timestamps)?;
        let duration_scale = scale(c.unit.as_deref().unwrap_or(default_unit))?;
        let ts_scale = match timestamp.map(|i| h[i].as_str()) {
            Some("elapsed" | "timestampns" | "startns") => 1.,
            Some("timestampus") => 1e3,
            Some("timestampms") => 1e6,
            _ => duration_scale,
        };
        let mut counters = vec![];
        for (i, k) in h.iter().enumerate() {
            if i == duration || Some(i) == timestamp {
                continue;
            }
            let unit = match k.as_str() {
                _ if c.counters.contains_key(&headers[i]) => &c.counters[&headers[i]],
                "gpuload" | "cpuload" | "gpuutilization" | "gpuutil" => "%",
                "gpupower" | "cpupower" => "W",
                "gputemp" | "cputemp" => "°C",
                "gpuclock" | "gpucoreclock" | "gpumemclock" | "cpumhz" => "MHz",
                "gpuvramused" | "vramused" | "ramused" | "swapused" | "processrss" => "GiB",
                "vrambytes" | "gpumemorybytes" | "memorybytes" => "bytes",
                "mscpubusy"
                | "mscpuwait"
                | "msinpresentapi"
                | "msgpubusy"
                | "msgputime"
                | "msgpuactive"
                | "gputime"
                | "msbetweenappstart"
                | "msbetweensimulationstart"
                | "msrenderpresentlatency"
                | "msgpuwait"
                | "msgpulatency"
                | "gpubusy"
                | "gpuwait"
                | "cpubusy"
                | "cpuwait"
                | "gpulatency"
                | "displayedtime"
                | "displaylatency"
                | "msuntildisplayed"
                | "msbetweendisplaychange"
                | "gpums"
                | "cpums"
                | "frametime" => "ms",
                "drawcalls" | "dispatches" | "triangles" | "dropped" => "count",
                _ => continue,
            };
            counters.push((
                i,
                headers[i].to_string(),
                (!unit.is_empty()).then(|| unit.to_string()),
            ));
        }
        for name in c.counters.keys() {
            ensure!(
                headers.iter().any(|v| v == name),
                "missing counter column {name}"
            );
        }
        let name = if timing {
            required(&c.name, &["name"])?
        } else {
            None
        };
        ensure!(
            !timing || (name.is_some() && timestamp.is_some()),
            "event rows require timestamp and name columns"
        );
        Ok(Some(Self {
            duration,
            timestamp,
            frame: required(&c.frame, &["FrameId", "FrameNumber", "frame"])?,
            name,
            track: required(&c.track, &["ThreadName", "thread", "track"])?,
            domain: c.domain.or(tracy_gpu.then_some(TrackDomain::Gpu)),
            counters,
            process: col(&["Application", "process"]),
            pid: col(&["ProcessID", "pid"]),
            swap: col(&["SwapChainAddress"]),
            duration_scale,
            ts_scale,
            format,
            source: h[duration].clone(),
            displayed: col(&["DisplayedTime"]),
        }))
    }
}

struct Stream {
    events: Events,
    cursor: u64,
    skipped: usize,
    sampled: usize,
    rows: usize,
}
impl Stream {
    fn new(format: SourceFormat) -> Self {
        Self {
            events: Events::new(format),
            cursor: 0,
            skipped: 0,
            sampled: 0,
            rows: 0,
        }
    }
    fn add(&mut self, l: &Layout, row: &StringRecord) -> Result<()> {
        let raw = row.get(l.duration).context("missing duration")?;
        if missing(raw) {
            self.skipped += 1;
            return Ok(());
        }
        let mut dur = number(raw).context("invalid duration")?;
        ensure!(dur >= 0., "negative duration");
        if dur == 0. {
            self.skipped += 1;
            return Ok(());
        }
        if l.source == "fps" {
            dur = 1000. / dur;
        }
        let dt = ns(dur, l.duration_scale)?;
        ensure!(dt > 0, "duration rounds to zero");
        let time = l
            .timestamp
            .map(|i| {
                ns(
                    number(row.get(i).unwrap_or("")).context("invalid timestamp")?,
                    l.ts_scale,
                )
            })
            .transpose()?;
        let start = if l.format == SourceFormat::MangoHud && l.timestamp.is_some() {
            let end = time.unwrap();
            let ts = end.saturating_sub(dt);
            if self.rows > 0 && ts > self.cursor.saturating_add(dt / 2) {
                self.sampled += 1;
            }
            ts
        } else {
            time.unwrap_or(self.cursor)
        };
        let end = start.checked_add(dt).context("frame timestamp overflow")?;
        if let Some(i) = l.name {
            let name = row.get(i).context("missing event name")?;
            let track = l.track.and_then(|i| row.get(i)).unwrap_or("Main");
            let domain = l.domain.unwrap_or_else(|| {
                if track.to_ascii_lowercase().starts_with("gpu") {
                    TrackDomain::Gpu
                } else {
                    TrackDomain::Cpu
                }
            });
            self.events.zone(crate::events::ZoneRecord {
                domain,
                track,
                name,
                category: "timing",
                start,
                end,
                key: None,
                annotations: vec![],
            });
        } else {
            let frame = l
                .frame
                .map(|i| {
                    row.get(i)
                        .context("missing frame number")?
                        .parse::<u64>()
                        .context("invalid frame number")
                })
                .transpose()?
                .unwrap_or(self.rows as u64);
            self.events.frame(frame, start, end);
            self.events
                .counter("Frame time", Some("ms"), start, dt as f64 / 1e6);
        }
        for (i, name, unit) in &l.counters {
            if let Some(v) = row.get(*i).and_then(number) {
                self.events.counter(name, unit.as_deref(), start, v);
            }
        }
        if let Some(v) = l.displayed.and_then(|i| row.get(i)) {
            self.events.counter(
                "Not displayed",
                Some("count"),
                start,
                if missing(v) { 1. } else { 0. },
            );
        }
        self.rows += 1;
        self.cursor = end;
        Ok(())
    }
}
fn parse_rows(
    rows: impl Iterator<Item = Result<StringRecord>>,
    c: &Columns,
    metadata: Option<&crate::manifest::ManifestMetadata>,
) -> Result<TraceSession> {
    let mut layout = None;
    let mut streams: BTreeMap<(String, String, String), Stream> = BTreeMap::new();
    for (idx, row) in rows.enumerate() {
        let row = row?;
        if layout.is_none() {
            ensure!(
                idx < 32,
                "no supported frame or event header in first 32 rows"
            );
            layout = Layout::recognize(&row, c)?;
            continue;
        }
        let l = layout.as_ref().unwrap();
        let field = |i: Option<usize>| i.and_then(|i| row.get(i)).unwrap_or("");
        let (app, pid, swap) = (field(l.process), field(l.pid), field(l.swap));
        if c.process
            .as_ref()
            .is_some_and(|v| !v.eq_ignore_ascii_case(app) && v != pid)
            || c.swapchain
                .as_ref()
                .is_some_and(|v| !v.eq_ignore_ascii_case(swap))
        {
            continue;
        }
        let stream = streams
            .entry((app.into(), pid.into(), swap.into()))
            .or_insert_with(|| Stream::new(l.format));
        stream
            .add(l, &row)
            .with_context(|| format!("row {}", idx + 1))?;
    }
    let l = layout.context("missing a supported frame duration or timing column")?;
    let count = streams.values().filter(|v| v.rows > 0).count();
    let (identity, mut stream) = streams
        .into_iter()
        .max_by_key(|(_, s)| s.rows)
        .context("no rows for selected process or swap chain")?;
    let s = &mut stream.events.session;
    if !identity.0.is_empty() {
        s.metadata.application = Some(identity.0.clone());
    }
    if count > 1 {
        s.metadata.ambiguous_stream = true;
        s.warnings.push(format!("Selected busiest of {count} streams ({} PID {} swap chain {}). Set columns.process and columns.swapchain to pin it.",identity.0,identity.1,identity.2));
    }
    if stream.skipped > 0 {
        s.warnings.push(format!(
            "Skipped {} missing or zero intervals",
            stream.skipped
        ));
    }
    if l.name.is_none() {
        s.metadata.frame_source = Some(l.source);
        if stream.sampled > stream.rows / 10 {
            s.metadata.capture_mode = Some("sampled".into());
            s.warnings.push(
                "Sparse MangoHud samples. Record with log_interval=0 to compare frame pacing."
                    .into(),
            );
        }
    }
    if let Some(metadata) = metadata {
        crate::manifest::merge_metadata(s, metadata)?;
    }
    stream.events.finish()
}
pub fn csv(reader: impl Read, c: &Columns) -> Result<TraceSession> {
    let mut r = ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(reader);
    parse_rows(r.records().map(|r| Ok(r?)), c, None)
}
pub fn json(value: Value, c: &Columns) -> Result<TraceSession> {
    let rows = value
        .as_array()
        .or_else(|| value.get("frames")?.as_array())
        .context("expected an array or a frames object")?;
    let mut header_names: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for row in rows {
        let obj = row.as_object().context("frame must be an object")?;
        for k in obj.keys() {
            if seen.insert(k.clone()) {
                header_names.push(k.clone());
            }
        }
    }
    ensure!(!header_names.is_empty(), "empty or invalid frame log");
    let headers: StringRecord = header_names.iter().map(String::as_str).collect();
    let records = rows.iter().map(|row| {
        let obj = row.as_object().context("frame must be an object")?;
        Ok(headers
            .iter()
            .map(|name| match obj.get(name) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(t)) => t.clone(),
                Some(v) => v.to_string(),
            })
            .collect())
    });
    let metadata = value
        .get("insights")
        .map(|m| serde_json::from_value::<crate::manifest::ManifestMetadata>(m.clone()))
        .transpose()?;
    parse_rows(
        std::iter::once(Ok(headers.clone())).chain(records),
        c,
        metadata.as_ref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separates_presentmon_swaps_and_missing_values() {
        let csv_text = "Application,ProcessID,SwapChainAddress,MsBetweenPresents,MsGPUBusy,DisplayedTime\r\nGame,2,A,12,3,NA\r\nGame,2,B,50,4,40\r\nGame,2,A,14,NA,14\n";
        let s = csv(csv_text.as_bytes(), &Columns::default()).unwrap();
        assert_eq!(s.source_format, SourceFormat::PresentMon);
        assert_eq!(s.frames.len(), 2);
        assert_eq!(s.end_ns, 26_000_000);
        assert_eq!(
            s.counters
                .iter()
                .find(|c| c.name == "MsGPUBusy")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(s.warnings.len(), 1);
        let b = csv(
            csv_text.as_bytes(),
            &Columns {
                swapchain: Some("B".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(b.end_ns, 50_000_000);
    }
    #[test]
    fn configured_counter_unit_overrides_the_column_default() {
        let columns = Columns {
            counters: BTreeMap::from([("GPUClock".into(), "GHz".into())]),
            ..Default::default()
        };
        let s = csv(b"FrameTimeMs,GPUClock\n10,1.5\n".as_slice(), &columns).unwrap();
        let clock = s.counters.iter().find(|c| c.name == "GPUClock").unwrap();
        assert_eq!(clock.unit.as_deref(), Some("GHz"));
        assert_eq!(clock.values()[0], 1.5);
    }

    #[test]
    fn mango_preamble_and_json_units() {
        let m=csv(b"os,cpu,gpu\nlinux,x,y\nfps,frametime,gpu_load,elapsed\n100,10,88,20000000\n100,10,99,30000000".as_slice(),&Columns::default()).unwrap();
        assert_eq!(m.source_format, SourceFormat::MangoHud);
        assert_eq!(m.end_ns, 20_000_000);
        let s = json(
            serde_json::json!([{"us":1500,"FrameId":24}]),
            &Columns {
                duration: Some("us".into()),
                unit: Some("us".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(s.frames[0].frame_number, 24);
        assert_eq!(s.end_ns, 1_500_000);
        assert!(csv(b"frametime\n-1".as_slice(), &Columns::default()).is_err());
    }
    #[test]
    fn imports_mapped_timing_events_and_tracy() {
        let s = csv(
            b"queue,pass,begin,length\nGPU1,Draw,3,0.001\n".as_slice(),
            &Columns {
                track: Some("queue".into()),
                name: Some("pass".into()),
                timestamp: Some("begin".into()),
                duration: Some("length".into()),
                unit: Some("s".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(s.tracks[0].domain(), TrackDomain::Gpu);
        assert_eq!(s.end_ns, 1_000_000);
        let s = csv(
            b"name,src_file,Time from start of program,GPU execution time\nShadow,src.cpp,50,100\n"
                .as_slice(),
            &Columns::default(),
        )
        .unwrap();
        assert_eq!(s.end_ns, 100);
    }

    #[test]
    fn json_union_headers_and_insights_clock_origin_shift() {
        let s = json(
            serde_json::json!({
                "insights": {
                    "clock_id": "monotonic",
                    "clock_origin_ns": 1000
                },
                "frames": [
                    {"timestamp_ms": 2000.0, "FrameTimeMs": 10.0},
                    {"timestamp_ms": 2010.0, "FrameTimeMs": 12.0, "gpu_load": 85.0}
                ]
            }),
            &Columns::default(),
        )
        .unwrap();
        assert_eq!(s.frames.len(), 2);
        // gpu_load only appeared on row 2, yet must still be captured in the header union.
        let gpu_load = s
            .counters
            .iter()
            .find(|c| c.name == "gpu_load")
            .expect("sparse column from later row preserved");
        assert_eq!(gpu_load.len(), 1);
        assert!((gpu_load.values()[0] - 85.0).abs() < 1e-6);
        // clock_origin_ns must include the 2000ms (2_000_000_000 ns) first-frame shift.
        assert_eq!(s.metadata.clock_origin_ns, Some(2_000_001_000));
    }
}
