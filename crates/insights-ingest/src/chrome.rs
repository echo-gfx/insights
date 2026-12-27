//! Chrome Trace Event JSON, including the SDK's optional frame and marker IDs.
//! Decode one event at a time. Timestamp and duration fields are in microseconds.
use crate::events::{Events, ns};
use anyhow::{Context, Result, ensure};
use insights_model::*;
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fmt,
    io::Read,
};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Event {
    ph: String,
    name: String,
    cat: String,
    pid: Value,
    tid: Value,
    ts: Option<f64>,
    dur: Option<f64>,
    args: Value,
    #[serde(rename = "id")]
    flow: Value,
}

struct Parser {
    out: Events,
    labels: HashMap<String, String>,
    explicit_cpu_tracks: HashSet<String>,
    stacks: HashMap<String, Vec<Event>>,
    flow_points: Vec<(String, u64, String, u8)>,
    incomplete: usize,
}

fn id(v: &Value) -> String {
    if v.is_null() {
        "0".into()
    } else if let Some(s) = v.as_str() {
        s.into()
    } else {
        v.to_string()
    }
}
fn is_gpu(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "gpu",
        "graphics queue",
        "compute queue",
        "copy queue",
        "transfer queue",
    ]
    .iter()
    .any(|k| lower.starts_with(k))
}
impl Parser {
    fn event(&mut self, mut e: Event) -> Result<()> {
        let track = format!("{}/{}", id(&e.pid), id(&e.tid));
        if e.ph == "M" {
            if e.name == "thread_name"
                && let Some(label) = e.args["name"].as_str()
            {
                self.labels.insert(track, label.to_string());
            }
            return Ok(());
        }
        if !matches!(
            e.ph.as_str(),
            "B" | "E" | "X" | "C" | "I" | "i" | "R" | "s" | "t" | "f"
        ) {
            return Ok(());
        }
        let mut start = ns(e.ts.context("missing event timestamp")?, 1000.)?;
        let end = match e.ph.as_str() {
            "B" => {
                self.stacks.entry(track).or_default().push(e);
                return Ok(());
            }
            "E" => {
                let Some(begin) = self.stacks.get_mut(&track).and_then(Vec::pop) else {
                    self.incomplete += 1;
                    return Ok(());
                };
                let end = start;
                e = begin;
                start = ns(e.ts.unwrap(), 1000.)?;
                end
            }
            "X" => start
                .checked_add(ns(e.dur.context("missing duration")?, 1000.)?)
                .context("timestamp overflow")?,
            "C" => {
                if let Some(args) = e.args.as_object() {
                    for (k, v) in args {
                        if let Some(val) = v.as_f64() {
                            let label = if k == "value" || k == &e.name {
                                e.name.clone()
                            } else {
                                format!("{} / {}", e.name, k)
                            };
                            self.out
                                .counter(&label, e.args["unit"].as_str(), start, val);
                        }
                    }
                }
                return Ok(());
            }
            "s" | "t" | "f" => {
                if !e.flow.is_null() {
                    self.flow_points.push((
                        track,
                        start,
                        format!("{}:{}", e.cat, id(&e.flow)),
                        e.ph.as_bytes()[0],
                    ));
                }
                return Ok(());
            }
            _ => {
                if e.cat == "insights.resource" {
                    let resource = ResourceEvent {
                        timestamp_ns: start,
                        resource_id: e.args["resource_id"]
                            .as_u64()
                            .context("missing resource_id")?,
                        bytes: e.args["bytes"].as_u64().context("missing resource size")?,
                        created: e.args["created"]
                            .as_bool()
                            .context("missing resource operation")?,
                    };
                    self.out.record(start, start.saturating_add(1));
                    self.out.session.resources.push(resource);
                } else if matches!(
                    e.cat.as_str(),
                    "insights.checkpoint" | "checkpoint" | "phase"
                ) {
                    self.out.checkpoint(start, e.name);
                } else {
                    // Ordinary instant markers must not reset the scene or split
                    // every sequence of consecutive over-budget frames.
                    self.out.zone(crate::events::ZoneRecord {
                        domain: TrackDomain::Other,
                        track: &format!("{track}/instant"),
                        name: &e.name,
                        category: &e.cat,
                        start,
                        end: start.saturating_add(1),
                        key: None,
                        annotations: vec![],
                    });
                }
                return Ok(());
            }
        };
        ensure!(end >= start, "negative duration for {}", e.name);
        if end == start {
            return Ok(());
        }
        let domain = match e.args["domain"].as_str() {
            Some("cpu") => {
                self.explicit_cpu_tracks.insert(track.clone());
                TrackDomain::Cpu
            }
            Some("gpu") => TrackDomain::Gpu,
            _ if e.cat.split(',').any(is_gpu) => TrackDomain::Gpu,
            _ => TrackDomain::Cpu,
        };
        if let Some(n) = e.args["frame_id"].as_u64()
            && (e.name == "Frame" || e.cat == "insights.frame")
        {
            self.out.frame(n, start, end);
        }
        let key = e.args["submit_id"].as_u64();
        let mut annotations = Vec::new();
        if let Some(args) = e.args.as_object() {
            for (k, v) in args {
                let strings = &mut self.out.session.strings;
                let value = if let Some(u) = v.as_u64() {
                    AnnotationValue::Uint(u)
                } else if let Some(n) = v.as_i64() {
                    AnnotationValue::Int(n)
                } else if let Some(f) = v.as_f64() {
                    AnnotationValue::Double(f)
                } else if let Some(b) = v.as_bool() {
                    AnnotationValue::Bool(b)
                } else if let Some(t) = v.as_str() {
                    AnnotationValue::String(strings.intern(t))
                } else {
                    continue;
                };
                annotations.push(RawAnnotation {
                    key_id: strings.intern(k),
                    value,
                });
            }
        }
        self.out.zone(crate::events::ZoneRecord {
            domain,
            track: &track,
            name: &e.name,
            category: &e.cat,
            start,
            end,
            key,
            annotations,
        });
        Ok(())
    }
}
struct Stream<'a>(&'a mut Parser);
impl<'de> DeserializeSeed<'de> for Stream<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Stream<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a traceEvents array or a Chrome trace object")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while let Some(e) = seq.next_element::<Event>()? {
            self.0.event(e).map_err(de::Error::custom)?;
        }
        Ok(())
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<(), M::Error> {
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "traceEvents" => {
                    map.next_value_seed(Stream(self.0))?;
                    found = true;
                }
                "insights" => self.0.out.session.metadata = map.next_value()?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        if !found {
            return Err(de::Error::missing_field("traceEvents"));
        }
        Ok(())
    }
}
pub fn parse(reader: impl Read) -> Result<TraceSession> {
    let mut p = Parser {
        out: Events::new(SourceFormat::ChromeTrace),
        labels: HashMap::new(),
        explicit_cpu_tracks: HashSet::new(),
        stacks: HashMap::new(),
        flow_points: vec![],
        incomplete: 0,
    };
    let mut d = serde_json::Deserializer::from_reader(reader);
    Stream(&mut p).deserialize(&mut d)?;
    d.end()?;
    p.incomplete += p.stacks.values().map(Vec::len).sum::<usize>();
    if p.incomplete > 0 {
        p.out
            .session
            .warnings
            .push(format!("Ignored {} unmatched B/E events", p.incomplete));
    }
    p.out
        .apply_track_labels(&p.labels, &p.explicit_cpu_tracks, is_gpu);
    p.out.attach_flows(p.flow_points);
    p.out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flow_ids_are_scoped_to_each_start_finish_pair() {
        let s = parse(
            br#"[
         {"ph":"X","name":"A","cat":"cpu","tid":1,"ts":0,"dur":30},
         {"ph":"X","name":"B","cat":"gpu","tid":2,"ts":0,"dur":30},
         {"ph":"s","tid":1,"ts":1,"id":1},{"ph":"f","tid":2,"ts":4,"id":1},
         {"ph":"s","tid":1,"ts":11,"id":1},{"ph":"f","tid":2,"ts":14,"id":1}
        ]"#
            .as_slice(),
        )
        .unwrap();
        assert_eq!(s.flows.len(), 2);
        assert_ne!(s.flows[0].flow_id, s.flows[1].flow_id);
    }

    #[test]
    fn nested_present_calls_only_count_once_per_frame() {
        let session = parse(
            br#"[
            {"ph":"X","name":"Present","tid":1,"ts":0,"dur":1000},
            {"ph":"X","name":"vkQueuePresentKHR","tid":1,"ts":10,"dur":980},
            {"ph":"X","name":"Present","tid":1,"ts":16000,"dur":1000},
            {"ph":"X","name":"vkQueuePresentKHR","tid":1,"ts":16010,"dur":980}
        ]"#
            .as_slice(),
        )
        .unwrap();
        assert_eq!(session.metadata.warmup_frames, 1);
        assert_eq!(session.frames.len(), 2);
        assert_eq!(session.frames[1].duration_ns(), 16_000_000);
    }

    #[test]
    fn chrome_complete_begin_end_counters_and_frames() {
        let s=parse(br#"{"traceEvents":[{"ph":"B","name":"Frame","ts":10,"tid":1,"args":{"frame_id":77}},{"ph":"X","name":"Draw","ts":11.2,"dur":1,"cat":"gpu","tid":2},{"ph":"C","ts":12,"name":"VRAM","args":{"value":22}},{"ph":"E","ts":14,"tid":1}]}"#.as_slice()).unwrap();
        assert_eq!(s.frames[0].frame_number, 77);
        assert_eq!(s.frames[0].duration_ns(), 4000);
        assert_eq!(s.tracks[1].domain(), TrackDomain::Gpu);
        assert_eq!(s.counters[0].samples[0].timestamp_ns, 2000);
        assert!(parse(b"{}".as_slice()).is_err());
    }

    #[test]
    fn late_and_midstream_thread_name_metadata_preserves_single_gpu_track() {
        let mid = parse(
            br#"[
                {"ph":"X","name":"Pass1","cat":"render","pid":1,"tid":2,"ts":10,"dur":5},
                {"ph":"M","name":"thread_name","pid":1,"tid":2,"args":{"name":"GPU Queue"}},
                {"ph":"X","name":"Pass2","cat":"render","pid":1,"tid":2,"ts":20,"dur":5}
            ]"#
            .as_slice(),
        )
        .unwrap();
        assert_eq!(mid.tracks.len(), 1);
        assert_eq!(mid.tracks[0].domain(), TrackDomain::Gpu);
        assert_eq!(mid.strings.get(mid.tracks[0].name_id), Some("GPU Queue"));
        assert_eq!(mid.tracks[0].lanes[0].slices.len(), 2);

        let end = parse(
            br#"[
                {"ph":"X","name":"Pass1","cat":"render","pid":1,"tid":2,"ts":10,"dur":5},
                {"ph":"X","name":"Pass2","cat":"render","pid":1,"tid":2,"ts":20,"dur":5},
                {"ph":"M","name":"thread_name","pid":1,"tid":2,"args":{"name":"GPU Queue"}}
            ]"#
            .as_slice(),
        )
        .unwrap();
        assert_eq!(end.tracks.len(), 1);
        assert_eq!(end.tracks[0].domain(), TrackDomain::Gpu);
        assert_eq!(end.strings.get(end.tracks[0].name_id), Some("GPU Queue"));
        assert_eq!(end.tracks[0].lanes[0].slices.len(), 2);
    }
}
