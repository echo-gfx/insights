//! Single-writer engine recorder. Queue timestamps must already be calibrated
//! to the CPU clock. The recorder never waits for GPU queries or opens drivers.
mod ffi;
pub use ffi::MarkerHook;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
};

#[derive(Debug)]
struct Pass {
    id: u64,
    name: String,
    start: u64,
}
#[derive(Debug)]
enum Event {
    Cpu(Pass, u64),
    Submit {
        key: u64,
        start: u64,
        end: u64,
    },
    Gpu {
        queue: String,
        pass: Pass,
        submit: u64,
        end: u64,
    },
    Counter {
        key: String,
        unit: String,
        time: u64,
        value: f64,
    },
    Checkpoint(String, u64),
    Resource {
        key: u64,
        bytes: u64,
        created: bool,
        time: u64,
    },
}
#[derive(Debug)]
struct Frame {
    id: u64,
    start: u64,
    end: u64,
    events: Vec<Event>,
}

pub struct Recorder {
    capacity: usize,
    history: VecDeque<Frame>,
    current: Option<Frame>,
    stack: Vec<Pass>,
    trigger: Option<(u64, usize)>,
    frozen: bool,
    threshold: Option<(u64, usize)>,
    pub metadata: insights_ir::CaptureMetadata,
}
impl Recorder {
    pub fn new(capacity: usize) -> Self {
        let mut metadata = insights_ir::CaptureMetadata {
            frame_source: Some("engine".into()),
            ..Default::default()
        };
        metadata.run_id = std::env::var("INSIGHTS_RUN_ID").ok();
        metadata.scenario = std::env::var("INSIGHTS_SCENARIO").ok();
        metadata.capture_mode = std::env::var("INSIGHTS_CAPTURE_MODE").ok();
        metadata.seed = std::env::var("INSIGHTS_SEED")
            .ok()
            .and_then(|v| v.parse().ok());
        Self {
            capacity: capacity.max(1),
            history: VecDeque::new(),
            current: None,
            stack: vec![],
            trigger: None,
            frozen: false,
            threshold: None,
            metadata,
        }
    }
    pub fn begin_frame(&mut self, id: u64, time_ns: u64) -> bool {
        if self.frozen
            || self.current.is_some()
            || self
                .history
                .back()
                .is_some_and(|f| f.end > time_ns || f.id >= id)
        {
            return false;
        }
        self.current = Some(Frame {
            id,
            start: time_ns,
            end: 0,
            events: vec![],
        });
        true
    }
    pub fn begin_pass(&mut self, id: u64, name: &str, time_ns: u64) -> bool {
        if name.is_empty()
            || self.current.as_ref().is_none_or(|f| time_ns < f.start)
            || self.stack.last().is_some_and(|p| p.start > time_ns)
        {
            return false;
        }
        self.stack.push(Pass {
            id,
            name: name.into(),
            start: time_ns,
        });
        true
    }
    pub fn end_pass(&mut self, time_ns: u64) -> bool {
        if self.stack.last().is_none_or(|p| p.start >= time_ns) {
            return false;
        }
        let pass = self.stack.pop().unwrap();
        self.current
            .as_mut()
            .unwrap()
            .events
            .push(Event::Cpu(pass, time_ns));
        true
    }
    fn record(&mut self, ts: u64, event: Event) -> bool {
        let Some(f) = self.current.as_mut().filter(|f| ts >= f.start) else {
            return false;
        };
        f.events.push(event);
        true
    }
    pub fn submit(&mut self, id: u64, start: u64, end: u64) -> bool {
        end > start
            && self.record(
                start,
                Event::Submit {
                    key: id,
                    start,
                    end,
                },
            )
    }
    /// Complete GPU queries may arrive after end_frame. False indicates that
    /// the frame was evicted or the timestamp interval was invalid.
    pub fn gpu_zone(
        &mut self,
        frame: u64,
        queue: &str,
        pass: (u64, &str),
        submit: u64,
        start: u64,
        end: u64,
    ) -> bool {
        if end <= start || queue.is_empty() || pass.1.is_empty() {
            return false;
        }
        let Some(f) = self
            .current
            .as_mut()
            .filter(|f| f.id == frame)
            .or_else(|| self.history.iter_mut().rev().find(|f| f.id == frame))
        else {
            return false;
        };
        f.events.push(Event::Gpu {
            queue: queue.into(),
            pass: Pass {
                id: pass.0,
                name: pass.1.into(),
                start,
            },
            submit,
            end,
        });
        true
    }
    pub fn counter(&mut self, name: &str, unit: &str, time: u64, value: f64) -> bool {
        value.is_finite()
            && !name.is_empty()
            && self.record(
                time,
                Event::Counter {
                    key: name.into(),
                    unit: unit.into(),
                    time,
                    value,
                },
            )
    }
    pub fn checkpoint(&mut self, name: &str, time: u64) -> bool {
        !name.is_empty() && self.record(time, Event::Checkpoint(name.into(), time))
    }
    pub fn resource(&mut self, id: u64, bytes: u64, created: bool, time: u64) -> bool {
        self.record(
            time,
            Event::Resource {
                key: id,
                bytes,
                created,
                time,
            },
        )
    }
    /// Freeze after post_frames subsequent complete frames, keeping the trigger.
    pub fn trigger(&mut self, post_frames: usize) -> bool {
        if self.trigger.is_some() || post_frames >= self.capacity {
            return false;
        }
        let Some(id) = self
            .current
            .as_ref()
            .or_else(|| self.history.back())
            .map(|f| f.id)
        else {
            return false;
        };
        self.trigger = Some((id, post_frames));
        self.frozen = self.current.is_none() && post_frames == 0;
        true
    }
    pub fn arm(&mut self, budget_ns: u64, post_frames: usize) -> bool {
        if budget_ns == 0 || post_frames >= self.capacity {
            return false;
        }
        self.threshold = Some((budget_ns, post_frames));
        true
    }
    pub fn frozen(&self) -> bool {
        self.frozen
    }
    pub fn trigger_frame(&self) -> Option<u64> {
        self.trigger.map(|v| v.0)
    }
    pub fn resume(&mut self) {
        self.trigger = None;
        self.frozen = false;
    }
    pub fn end_frame(&mut self, time_ns: u64) -> bool {
        if !self.stack.is_empty() || self.current.as_ref().is_none_or(|f| time_ns <= f.start) {
            return false;
        }
        let mut f = self.current.take().unwrap();
        f.end = time_ns;
        if self.trigger.is_none()
            && let Some((budget, post)) = self.threshold
            && f.end - f.start > budget
        {
            self.trigger = Some((f.id, post));
        }
        if let Some((id, remaining)) = &mut self.trigger {
            if *id != f.id {
                *remaining = remaining.saturating_sub(1);
            }
            self.frozen = *remaining == 0;
        }
        if self.history.len() >= self.capacity {
            self.history.pop_front();
        }
        self.history.push_back(f);
        true
    }
    pub fn save(&self, path: impl AsRef<Path>) -> io::Result<()> {
        if self.history.is_empty() {
            return Err(io::Error::other("no complete frames"));
        }
        let mut writer = BufWriter::new(File::create(path)?);
        self.write(&mut writer)?;
        writer.flush()
    }
    /// Serialize complete frames only. JSON encoding and queue registration
    /// happen on export, outside of the render loop.
    pub fn write(&self, mut w: impl Write) -> io::Result<()> {
        fn us(ns: u64) -> f64 {
            ns as f64 / 1000.
        }
        let mut queues = BTreeMap::new();
        for f in &self.history {
            for e in &f.events {
                if let Event::Gpu { queue, .. } = e {
                    let id = queues.len() + 2;
                    queues.entry(queue).or_insert(id);
                }
            }
        }
        write!(
            w,
            "{{\"insights\":{},\"trigger_frame\":{},\"traceEvents\":[",
            serde_json::to_string(&self.metadata)?,
            json!(self.trigger_frame())
        )?;
        let mut first = true;
        let mut emit = |value: Value| -> io::Result<()> {
            if !first {
                w.write_all(b",")?;
            }
            first = false;
            serde_json::to_writer(&mut w, &value)?;
            Ok(())
        };
        emit(
            json!({"ph":"M","name":"thread_name","pid":1,"tid":1,"args":{"name":"Render thread"}}),
        )?;
        for (name, id) in &queues {
            emit(json!({"ph":"M","name":"thread_name","pid":1,"tid":id,"args":{"name":name}}))?;
        }
        for f in &self.history {
            emit(
                json!({"ph":"X","pid":1,"tid":1,"name":"Frame","cat":"insights.frame","ts":us(f.start),"dur":us(f.end-f.start),"args":{"frame_id":f.id,"domain":"cpu"}}),
            )?;
            for e in &f.events {
                let v = match e {
                    Event::Cpu(p, end) => {
                        json!({"ph":"X","pid":1,"tid":1,"name":p.name,"ts":us(p.start),"dur":us(end-p.start),"args":{"domain":"cpu","pass_id":p.id,"frame_id":f.id}})
                    }
                    Event::Submit { key, start, end } => {
                        json!({"ph":"X","pid":1,"tid":1,"name":"QueueSubmit","ts":us(*start),"dur":us(end-start),"args":{"domain":"cpu","submit_id":key,"frame_id":f.id}})
                    }
                    Event::Gpu {
                        queue,
                        pass,
                        submit,
                        end,
                    } => {
                        json!({"ph":"X","pid":1,"tid":queues[queue],"cat":"gpu","name":pass.name,"ts":us(pass.start),"dur":us(end-pass.start),"args":{"domain":"gpu","pass_id":pass.id,"frame_id":f.id,"submit_id":submit}})
                    }
                    Event::Counter {
                        key,
                        unit,
                        time,
                        value,
                    } => {
                        json!({"ph":"C","pid":1,"tid":1,"name":key,"ts":us(*time),"args":{"value":value,"unit":unit}})
                    }
                    Event::Checkpoint(name, time) => {
                        json!({"ph":"i","s":"p","pid":1,"tid":1,"name":name,"cat":"insights.checkpoint","ts":us(*time)})
                    }
                    Event::Resource {
                        key,
                        bytes,
                        created,
                        time,
                    } => {
                        json!({"ph":"i","s":"p","pid":1,"tid":1,"name":if *created{"Create"}else{"Destroy"},"cat":"insights.resource","ts":us(*time),"args":{"resource_id":key,"bytes":bytes,"created":created}})
                    }
                };
                emit(v)?;
            }
        }
        w.write_all(b"]}")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trigger_retains_complete_frames_and_accepts_late_queries() {
        let mut r = Recorder::new(3);
        assert!(r.arm(12, 1));
        for i in 0..5 {
            assert!(r.begin_frame(i, 20 * i));
            assert!(r.begin_pass(1, "Outer", 20 * i));
            assert!(!r.end_frame(20 * i + 10));
            assert!(r.end_pass(20 * i + 2));
            assert!(r.end_frame(20 * i + if i == 3 { 15 } else { 10 }));
        }
        assert!(r.frozen());
        assert_eq!(r.trigger_frame(), Some(3));
        assert!(!r.begin_frame(5, 100));
        assert!(!r.gpu_zone(1, "GPU", (1, "Draw"), 7, 21, 22));
        assert!(r.gpu_zone(3, "GPU", (1, "Draw"), 7, 65, 67));
        assert_eq!(r.history.front().unwrap().id, 2);
        r.resume();
        assert!(r.begin_frame(5, 100));
    }
}
