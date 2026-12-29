use std::collections::BTreeMap;

use insights_model::{SampleKind, StackId, StringId, TraceSession};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleFrameSummary {
    pub kind: SampleKind,
    pub thread: String,
    pub path: Vec<String>,
    pub depth: usize,
    pub self_samples: u64,
    pub total_samples: u64,
    pub latest_ns: u64,
    pub has_children: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleHotspot {
    pub kind: SampleKind,
    pub thread: String,
    pub function: String,
    pub self_samples: u64,
    pub total_samples: u64,
    pub representative_stack: Vec<String>,
    pub latest_ns: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SampleProfile {
    pub total_samples: u64,
    pub cpu_samples: u64,
    pub allocation_samples: u64,
    /// Pre-aggregated and weighted call-tree rows, in parent-before-child order.
    pub call_tree: Vec<SampleFrameSummary>,
    /// Self-time hotspots sorted by descending sample count.
    pub hotspots: Vec<SampleHotspot>,
}

#[derive(Default)]
struct StackCount {
    samples: u64,
    latest_ns: u64,
}

#[derive(Default)]
struct HotspotAcc {
    self_samples: u64,
    total_samples: u64,
    representative_stack: Option<StackId>,
    representative_weight: u64,
    latest_ns: u64,
}

#[derive(Default)]
struct ProfileTreeNode {
    self_samples: u64,
    total_samples: u64,
    latest_ns: u64,
    children: FxHashMap<StringId, ProfileTreeNode>,
}

impl ProfileTreeNode {
    fn flatten(
        &self,
        session: &TraceSession,
        kind: SampleKind,
        thread: &str,
        path: &mut Vec<String>,
        rows: &mut Vec<SampleFrameSummary>,
    ) {
        let mut children: Vec<(&str, &ProfileTreeNode)> = self
            .children
            .iter()
            .map(|(&fid, node)| (session.strings.get(fid).unwrap_or("Unknown"), node))
            .collect();
        children.sort_unstable_by(|(name_a, node_a), (name_b, node_b)| {
            node_b
                .total_samples
                .cmp(&node_a.total_samples)
                .then_with(|| name_a.cmp(name_b))
        });
        for (name, node) in children {
            path.push(name.to_owned());
            rows.push(SampleFrameSummary {
                kind,
                thread: thread.to_owned(),
                path: path.clone(),
                depth: path.len() - 1,
                self_samples: node.self_samples,
                total_samples: node.total_samples,
                latest_ns: node.latest_ns,
                has_children: !node.children.is_empty(),
            });
            node.flatten(session, kind, thread, path, rows);
            path.pop();
        }
    }
}

/// Aggregates point observations by complete stack, then derives self and
/// inclusive sample counts without treating samples as elapsed durations.
pub fn summarize_sample_profile(session: &TraceSession) -> SampleProfile {
    summarize_sample_profile_in_range(session, None)
}

/// Aggregates samples whose timestamps fall inside the half-open time range.
///
/// The hot aggregation loop operates solely on integer `(SampleKind, StringId, StackId)`
/// keys and resolves strings only when materializing final output rows.
pub fn summarize_sample_profile_in_range(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
) -> SampleProfile {
    let mut stacks = FxHashMap::<(SampleKind, StringId, StackId), StackCount>::default();

    for track in &session.tracks {
        let Some((kind, lane)) = track.as_samples() else {
            continue;
        };
        let range = match time_range {
            Some((start, end)) => lane.interval_range(start, end),
            None => 0..lane.len(),
        };
        let timestamps = lane.timestamps();
        let stack_ids = lane.stack_ids();
        let thread_id = track.name_id;
        for index in range {
            let ts = timestamps[index];
            let stack_id = stack_ids[index];
            let count = stacks.entry((kind, thread_id, stack_id)).or_default();
            count.samples = count.samples.saturating_add(1);
            count.latest_ns = count.latest_ns.max(ts);
        }
    }

    let mut profile = SampleProfile::default();
    if stacks.is_empty() {
        return profile;
    }

    let mut roots = FxHashMap::<(SampleKind, StringId), ProfileTreeNode>::default();
    let mut hotspots = FxHashMap::<(SampleKind, StringId, StringId), HotspotAcc>::default();
    let mut frame_ids = Vec::new();
    let mut seen_frames = FxHashSet::<StringId>::default();
    let mut stack_buf_a = Vec::new();
    let mut stack_buf_b = Vec::new();

    for ((kind, thread_id, stack_id), count) in stacks {
        session.stacks.root_to_leaf(stack_id, &mut frame_ids);
        let Some(&leaf_id) = frame_ids.last() else {
            continue;
        };

        profile.total_samples = profile.total_samples.saturating_add(count.samples);
        match kind {
            SampleKind::Cpu => {
                profile.cpu_samples = profile.cpu_samples.saturating_add(count.samples);
            }
            SampleKind::Allocation => {
                profile.allocation_samples =
                    profile.allocation_samples.saturating_add(count.samples);
            }
        }

        let hotspot = hotspots.entry((kind, thread_id, leaf_id)).or_default();
        hotspot.self_samples = hotspot.self_samples.saturating_add(count.samples);
        hotspot.latest_ns = hotspot.latest_ns.max(count.latest_ns);
        let replace_rep = match hotspot.representative_stack {
            None => true,
            Some(prev_stack_id) => {
                count.samples > hotspot.representative_weight
                    || (count.samples == hotspot.representative_weight
                        && stack_cmp_lex(
                            session,
                            stack_id,
                            prev_stack_id,
                            &mut stack_buf_a,
                            &mut stack_buf_b,
                        )
                        .is_lt())
            }
        };
        if replace_rep {
            hotspot.representative_weight = count.samples;
            hotspot.representative_stack = Some(stack_id);
        }

        seen_frames.clear();
        for &fid in &frame_ids {
            if seen_frames.insert(fid) {
                let item = hotspots.entry((kind, thread_id, fid)).or_default();
                item.total_samples = item.total_samples.saturating_add(count.samples);
            }
        }

        let mut node = roots.entry((kind, thread_id)).or_default();
        let last_idx = frame_ids.len() - 1;
        for (idx, &fid) in frame_ids.iter().enumerate() {
            node = node.children.entry(fid).or_default();
            node.total_samples = node.total_samples.saturating_add(count.samples);
            node.latest_ns = node.latest_ns.max(count.latest_ns);
            if idx == last_idx {
                node.self_samples = node.self_samples.saturating_add(count.samples);
            }
        }
    }

    // Materialize thread names once per unique (kind, thread_id).
    let mut thread_names = BTreeMap::<(SampleKind, String), StringId>::new();
    for &(kind, thread_id) in roots.keys() {
        let name = sample_thread_name(session.strings.get(thread_id).unwrap_or("JVM thread"), kind);
        thread_names.insert((kind, name), thread_id);
    }

    let mut path = Vec::new();
    for ((kind, thread), thread_id) in &thread_names {
        if let Some(root) = roots.get(&(*kind, *thread_id)) {
            root.flatten(session, *kind, thread, &mut path, &mut profile.call_tree);
        }
    }

    let mut resolved_threads = FxHashMap::<(SampleKind, StringId), String>::default();
    profile.hotspots = hotspots
        .into_iter()
        .map(|((kind, thread_id, func_id), acc)| {
            let thread = resolved_threads
                .entry((kind, thread_id))
                .or_insert_with(|| {
                    sample_thread_name(session.strings.get(thread_id).unwrap_or("JVM thread"), kind)
                })
                .clone();
            let function = session.strings.get(func_id).unwrap_or("Unknown").to_owned();
            let representative_stack = match acc.representative_stack {
                Some(rep_id) => {
                    session.stacks.root_to_leaf(rep_id, &mut frame_ids);
                    frame_ids
                        .iter()
                        .filter_map(|&fid| session.strings.get(fid).map(str::to_owned))
                        .collect()
                }
                None => Vec::new(),
            };
            SampleHotspot {
                kind,
                thread,
                function,
                self_samples: acc.self_samples,
                total_samples: acc.total_samples,
                representative_stack,
                latest_ns: acc.latest_ns,
            }
        })
        .collect();

    profile.hotspots.sort_unstable_by(|a, b| {
        b.self_samples
            .cmp(&a.self_samples)
            .then_with(|| b.total_samples.cmp(&a.total_samples))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.function.cmp(&b.function))
            .then_with(|| a.thread.cmp(&b.thread))
    });
    profile
}

fn stack_cmp_lex(
    session: &TraceSession,
    a: StackId,
    b: StackId,
    buf_a: &mut Vec<StringId>,
    buf_b: &mut Vec<StringId>,
) -> std::cmp::Ordering {
    session.stacks.root_to_leaf(a, buf_a);
    session.stacks.root_to_leaf(b, buf_b);
    for (&fa, &fb) in buf_a.iter().zip(buf_b.iter()) {
        if fa == fb {
            continue;
        }
        let sa = session.strings.get(fa).unwrap_or("");
        let sb = session.strings.get(fb).unwrap_or("");
        let ord = sa.cmp(sb);
        if ord.is_ne() {
            return ord;
        }
    }
    buf_a.len().cmp(&buf_b.len())
}

fn sample_thread_name(track_name: &str, kind: SampleKind) -> String {
    let suffix = match kind {
        SampleKind::Cpu => " · CPU samples/",
        SampleKind::Allocation => " · Allocation samples/",
    };
    track_name.split_once(suffix).map_or_else(
        || track_name.to_owned(),
        |(thread, id)| format!("{thread}/{id}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{CallStackTable, RawSample, SampleLane, StringPool, Track, TrackKind};

    fn sample_trace() -> TraceSession {
        let mut strings = StringPool::default();
        let mut stacks = CallStackTable::default();
        let track_name = strings.intern("Render thread · CPU samples/12");
        let main_id = strings.intern("Main.loop");
        let scene_id = strings.intern("Scene.render");
        let leaf_id = strings.intern("Leaf.draw");
        let worker_id = strings.intern("Worker.run");
        let s1 = stacks.intern_stack([main_id, scene_id, leaf_id]).unwrap();
        let s2 = stacks.intern_stack([worker_id]).unwrap();
        let lane = SampleLane::from_raw(
            vec![
                RawSample {
                    timestamp_ns: 10,
                    stack_id: s1,
                    weight: 1,
                },
                RawSample {
                    timestamp_ns: 20,
                    stack_id: s1,
                    weight: 1,
                },
                RawSample {
                    timestamp_ns: 30,
                    stack_id: s2,
                    weight: 1,
                },
            ],
            Vec::new(),
        );
        let track = Track::from_samples(
            0,
            track_name,
            TrackKind::Thread { tid: 12 },
            None,
            SampleKind::Cpu,
            lane,
        );
        TraceSession {
            source_format: insights_model::SourceFormat::Jfr,
            strings,
            stacks,
            tracks: vec![track],
            end_ns: 31,
            ..TraceSession::empty()
        }
    }

    #[test]
    fn sample_profile_uses_stack_weight_and_separates_self_from_total() {
        let profile = summarize_sample_profile(&sample_trace());

        assert_eq!(profile.total_samples, 3);
        assert_eq!(profile.cpu_samples, 3);
        assert_eq!(profile.allocation_samples, 0);
        let leaf = profile
            .hotspots
            .iter()
            .find(|hotspot| hotspot.function == "Leaf.draw")
            .unwrap();
        assert_eq!(leaf.self_samples, 2);
        assert_eq!(leaf.total_samples, 2);
        assert_eq!(leaf.thread, "Render thread/12");
        assert_eq!(
            leaf.representative_stack,
            ["Main.loop", "Scene.render", "Leaf.draw"]
        );
        let paths = profile
            .call_tree
            .iter()
            .map(|frame| frame.path.join("/"))
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            [
                "Main.loop",
                "Main.loop/Scene.render",
                "Main.loop/Scene.render/Leaf.draw",
                "Worker.run",
            ]
        );
        let caller = profile
            .hotspots
            .iter()
            .find(|hotspot| hotspot.function == "Scene.render")
            .unwrap();
        assert_eq!(caller.self_samples, 0);
        assert_eq!(caller.total_samples, 2);
        let frame = profile
            .call_tree
            .iter()
            .find(|frame| frame.path == ["Main.loop"])
            .unwrap();
        assert_eq!(frame.total_samples, 2);
        assert!(frame.has_children);
    }

    #[test]
    fn sample_profile_range_uses_half_open_timestamp_bounds() {
        let profile = summarize_sample_profile_in_range(&sample_trace(), Some((10, 30)));
        assert_eq!(profile.total_samples, 2);
        assert_eq!(profile.hotspots[0].function, "Leaf.draw");
        assert_eq!(profile.hotspots[0].self_samples, 2);
    }
}
