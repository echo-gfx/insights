use std::sync::{Arc, OnceLock};

use insights_model::TraceSession;

use crate::{
    BottomUpEntry, BottomUpIndex, CallGraph, CallTreeRow, ExactQuantiles, MarkerSummary,
    SampleProfile, summarize_bottom_up, summarize_call_tree, summarize_call_tree_from_graph,
    summarize_sample_profile_in_range,
};

/// Sorted summaries and their call-tree indices must be published together.
#[derive(Clone, Default)]
struct MarkerTable {
    rows: Arc<Vec<MarkerSummary>>,
    index_by_node: Arc<Vec<usize>>,
}

impl MarkerTable {
    fn build(graph: &CallGraph, session: &TraceSession) -> Self {
        let mut rows = graph.to_marker_summaries(session, None);
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_unstable_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            b.inclusive_time_ns
                .cmp(&a.inclusive_time_ns)
                .then_with(|| a.domain.cmp(&b.domain))
                .then_with(|| a.path.cmp(&b.path))
        });
        let mut index_by_node = vec![0; order.len()];
        for (row, &node) in order.iter().enumerate() {
            index_by_node[node] = row;
        }
        // Apply the permutation in place. Reuse the index buffer instead
        // of allocating a second table of paths and statistics.
        order.copy_from_slice(&index_by_node);
        for row in 0..order.len() {
            while order[row] != row {
                let destination = order[row];
                rows.swap(row, destination);
                order.swap(row, destination);
            }
        }
        Self {
            rows: Arc::new(rows),
            index_by_node: Arc::new(index_by_node),
        }
    }
}

/// Query results shared by every view of one immutable recording snapshot.
/// Shared sessions compute specialized views on demand.
#[derive(Clone)]
pub struct SessionAnalysis {
    session: Option<Arc<TraceSession>>,
    time_range: Option<(u64, u64)>,
    has_samples: bool,
    graph: Arc<CallGraph>,
    approximate: bool,
    exact_quantiles: OnceLock<Arc<ExactQuantiles>>,
    exact_markers: OnceLock<Arc<Vec<MarkerSummary>>>,
    table: OnceLock<MarkerTable>,
    bottom_up_index: OnceLock<Arc<BottomUpIndex>>,
    bottom_up: OnceLock<Arc<Vec<BottomUpEntry>>>,
    call_tree: OnceLock<Arc<Vec<CallTreeRow>>>,
    sample_profile: OnceLock<Arc<SampleProfile>>,
}

impl Default for SessionAnalysis {
    fn default() -> Self {
        Self {
            session: None,
            time_range: None,
            has_samples: false,
            graph: Arc::default(),
            approximate: false,
            exact_quantiles: OnceLock::from(Arc::new(ExactQuantiles::default())),
            exact_markers: OnceLock::new(),
            table: OnceLock::from(MarkerTable::default()),
            bottom_up_index: OnceLock::from(Arc::new(BottomUpIndex::default())),
            bottom_up: OnceLock::from(Arc::new(Vec::new())),
            call_tree: OnceLock::from(Arc::new(Vec::new())),
            sample_profile: OnceLock::from(Arc::new(SampleProfile::default())),
        }
    }
}

impl SessionAnalysis {
    /// Build all views eagerly from a borrowed snapshot using exact quantiles.
    pub fn new(session: &TraceSession, time_range: Option<(u64, u64)>) -> Self {
        let graph = Arc::new(CallGraph::build_exact(session, time_range, None));
        let table = MarkerTable::build(&graph, session);
        let bottom_up_index = Arc::new(BottomUpIndex::build(&graph));
        let bottom_up = Arc::new(bottom_up_index.materialize(&graph, session));
        let call_tree = Arc::new(summarize_call_tree_from_graph(&graph, &table.index_by_node));
        let sample_profile = Arc::new(summarize_sample_profile_in_range(session, time_range));
        let exact = Arc::new(ExactQuantiles {
            by_node: graph
                .nodes
                .iter()
                .map(|n| (n.p50_ns, n.p95_ns, n.p99_ns))
                .collect(),
        });
        Self {
            session: None,
            time_range,
            has_samples: session.has_sample_tracks(),
            graph,
            approximate: false,
            exact_quantiles: OnceLock::from(exact),
            exact_markers: OnceLock::new(),
            table: OnceLock::from(table),
            bottom_up_index: OnceLock::from(bottom_up_index),
            bottom_up: OnceLock::from(bottom_up),
            call_tree: OnceLock::from(call_tree),
            sample_profile: OnceLock::from(sample_profile),
        }
    }

    /// Build the fast HDR-backed [`CallGraph`] while retaining an immutable shared
    /// session for lazy exact quantiles and specialized views.
    pub fn from_shared(session: Arc<TraceSession>, time_range: Option<(u64, u64)>) -> Self {
        let graph = CallGraph::build(&session, time_range, None);
        Self::shared(session, time_range, graph)
    }

    /// Prepare a bounded snapshot on a background worker. Build the exact
    /// graph once and publish its sorted table before the first paint.
    pub fn prepare_shared(session: Arc<TraceSession>, time_range: Option<(u64, u64)>) -> Self {
        let graph = CallGraph::build_exact(&session, time_range, None);
        let analysis = Self::shared(session, time_range, graph);
        analysis.table();
        analysis
    }

    fn shared(
        session: Arc<TraceSession>,
        time_range: Option<(u64, u64)>,
        graph: CallGraph,
    ) -> Self {
        Self {
            has_samples: session.has_sample_tracks(),
            session: Some(session),
            time_range,
            approximate: graph.nodes.iter().any(|node| !node.quantiles_exact),
            graph: Arc::new(graph),
            exact_quantiles: OnceLock::new(),
            exact_markers: OnceLock::new(),
            table: OnceLock::new(),
            bottom_up_index: OnceLock::new(),
            bottom_up: OnceLock::new(),
            call_tree: OnceLock::new(),
            sample_profile: OnceLock::new(),
        }
    }

    pub fn has_samples(&self) -> bool {
        self.has_samples
    }

    pub fn call_graph(&self) -> Arc<CallGraph> {
        self.graph.clone()
    }

    pub fn cached_exact_quantiles(&self) -> Option<Arc<ExactQuantiles>> {
        self.exact_quantiles.get().cloned()
    }

    pub fn has_approximate_quantiles(&self) -> bool {
        self.approximate && self.exact_quantiles.get().is_none()
    }

    /// Returns the best available row set and whether its quantiles are exact.
    pub fn best_markers(&self) -> (Arc<Vec<MarkerSummary>>, bool) {
        if self.has_approximate_quantiles() {
            (self.table().rows.clone(), false)
        } else {
            (self.exact_markers(), true)
        }
    }

    pub fn exact_quantiles(&self) -> Arc<ExactQuantiles> {
        self.exact_quantiles
            .get_or_init(|| {
                let graph = self.call_graph();
                let Some(session) = &self.session else {
                    return Arc::new(ExactQuantiles::default());
                };
                Arc::new(graph.compute_exact_quantiles(session, self.time_range, None))
            })
            .clone()
    }

    pub fn cached_bottom_up(&self) -> Option<Arc<Vec<BottomUpEntry>>> {
        self.bottom_up.get().cloned()
    }

    pub fn cached_call_tree(&self) -> Option<Arc<Vec<CallTreeRow>>> {
        self.call_tree.get().cloned()
    }

    pub fn cached_sample_profile(&self) -> Option<Arc<SampleProfile>> {
        self.sample_profile.get().cloned()
    }

    pub fn bottom_up_index(&self) -> Arc<BottomUpIndex> {
        self.bottom_up_index
            .get_or_init(|| Arc::new(BottomUpIndex::build(&self.call_graph())))
            .clone()
    }

    fn table(&self) -> &MarkerTable {
        self.table.get_or_init(|| {
            let session = self
                .session
                .as_ref()
                .expect("borrowed analyses prepare their table eagerly");
            MarkerTable::build(&self.graph, session)
        })
    }

    /// Percentiles never change inclusive-time order or call-tree indices.
    pub fn exact_markers(&self) -> Arc<Vec<MarkerSummary>> {
        if !self.approximate {
            return self.table().rows.clone();
        }
        self.exact_markers
            .get_or_init(|| {
                let exact = self.exact_quantiles();
                let table = self.table();
                let mut rows = table.rows.as_ref().clone();
                for (&index, &quantiles) in table.index_by_node.iter().zip(&exact.by_node) {
                    let stats = &mut rows[index].stats;
                    (stats.p50_ns, stats.p95_ns, stats.p99_ns) = quantiles;
                }
                Arc::new(rows)
            })
            .clone()
    }

    pub fn markers(&self) -> Arc<Vec<MarkerSummary>> {
        self.best_markers().0
    }

    pub fn bottom_up(&self) -> Arc<Vec<BottomUpEntry>> {
        self.bottom_up
            .get_or_init(|| {
                if let Some(session) = &self.session {
                    let graph = self.call_graph();
                    let index = self.bottom_up_index();
                    Arc::new(index.materialize(&graph, session))
                } else {
                    Arc::new(summarize_bottom_up(&self.markers()))
                }
            })
            .clone()
    }

    pub fn call_tree(&self) -> Arc<Vec<CallTreeRow>> {
        self.call_tree
            .get_or_init(|| {
                let graph = self.call_graph();
                if graph.nodes.is_empty() {
                    return Arc::new(summarize_call_tree(&self.markers()));
                }
                Arc::new(summarize_call_tree_from_graph(
                    &graph,
                    &self.table().index_by_node,
                ))
            })
            .clone()
    }

    pub fn sample_profile(&self) -> Arc<SampleProfile> {
        self.sample_profile
            .get_or_init(|| {
                let Some(session) = &self.session else {
                    return Arc::new(SampleProfile::default());
                };
                if !self.has_samples {
                    return Arc::new(SampleProfile::default());
                }
                Arc::new(summarize_sample_profile_in_range(session, self.time_range))
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{
        CallStackTable, RawSample, SampleKind, SampleLane, SourceFormat, StringPool, Track,
        TrackKind,
    };

    fn sampled_session() -> TraceSession {
        let mut strings = StringPool::default();
        let mut stacks = CallStackTable::default();
        let track_name = strings.intern("Main · CPU samples/1");
        let main_id = strings.intern("Main.loop");
        let leaf_id = strings.intern("Leaf.run");
        let stack_id = stacks.intern_stack([main_id, leaf_id]).unwrap();
        let lane = SampleLane::from_raw(
            vec![RawSample {
                timestamp_ns: 10,
                stack_id,
                weight: 1,
            }],
            Vec::new(),
        );
        TraceSession {
            source_format: SourceFormat::Jfr,
            strings,
            stacks,
            tracks: vec![Track::from_samples(
                0,
                track_name,
                TrackKind::Thread { tid: 1 },
                None,
                SampleKind::Cpu,
                lane,
            )],
            ..TraceSession::empty()
        }
    }

    #[test]
    fn shared_analysis_memoizes_each_view_and_skips_non_sample_profiles() {
        let session = Arc::new(sampled_session());
        let analysis = SessionAnalysis::from_shared(session.clone(), None);
        assert!(analysis.has_samples());
        assert!(analysis.bottom_up.get().is_none());
        assert!(analysis.call_tree.get().is_none());
        assert!(analysis.sample_profile.get().is_none());
        assert!(Arc::ptr_eq(&analysis.markers(), &analysis.markers()));
        assert!(Arc::ptr_eq(&analysis.call_tree(), &analysis.call_tree()));
        assert!(Arc::ptr_eq(&analysis.bottom_up(), &analysis.bottom_up()));
        assert!(analysis.sample_profile().total_samples > 0);
        assert!(Arc::ptr_eq(
            &analysis.sample_profile(),
            &analysis.sample_profile()
        ));

        let timed = SessionAnalysis::from_shared(Arc::new(TraceSession::empty()), None);
        assert!(!timed.has_samples());
        assert_eq!(timed.sample_profile().total_samples, 0);
    }

    #[test]
    fn exact_markers_upgrades_cached_hdr_preview_and_markers_follows() {
        use insights_model::RawSlice;

        let mut strings = StringPool::default();
        let track_name = strings.intern("Main");
        let work_name = strings.intern("Work");
        let cat_name = strings.intern("cpu");
        let mut t = 0_u64;
        let mut raw_slices = Vec::with_capacity(100);
        for i in 1..=100_u64 {
            let dur_ns = if i <= 94 {
                100_000
            } else {
                100_000 + (i - 94) * 10_000
            };
            raw_slices.push(RawSlice {
                start_ns: t,
                dur_ns,
                depth: 0,
                name_id: work_name,
                category_id: cat_name,
                correlation_key: None,
            });
            t += dur_ns + 1_000;
        }
        let session = Arc::new(TraceSession {
            source_format: SourceFormat::Synthetic,
            strings,
            start_ns: 0,
            end_ns: t,
            tracks: vec![Track::from_raw_slices(
                0,
                track_name,
                TrackKind::Thread { tid: 1 },
                None,
                raw_slices,
            )],
            ..TraceSession::empty()
        });

        let expected = CallGraph::build_exact(&session, None, None);
        let expected_p95 = expected
            .nodes
            .iter()
            .find(|n| n.name_id == work_name)
            .unwrap()
            .p95_ns;

        let prepared = SessionAnalysis::prepare_shared(session.clone(), None);
        let analysis = SessionAnalysis::from_shared(session, None);
        // Populate the HDR preview cache first.
        let _preview = analysis.markers();
        let exact = analysis.exact_markers();
        let work_exact = exact
            .iter()
            .find(|m| m.path.last().map(String::as_str) == Some("Work"))
            .unwrap();
        assert_eq!(work_exact.stats.p95_ns, expected_p95);
        assert_eq!(prepared.markers(), exact);
        assert!(!prepared.has_approximate_quantiles());

        // Once exact quantiles are computed, markers() also serves exact values.
        let upgraded = analysis.markers();
        let work_upgraded = upgraded
            .iter()
            .find(|m| m.path.last().map(String::as_str) == Some("Work"))
            .unwrap();
        assert_eq!(work_upgraded.stats.p95_ns, expected_p95);
    }

    #[test]
    fn prepared_table_is_exact_and_keeps_tree_indices_across_ties_and_scopes() {
        let mut session = sampled_session();
        let thread = session.strings.intern("Main");
        let category = session.strings.intern("cpu");
        let slices = [
            ("Z", 0, 10, 0),
            ("B", 1, 5, 1),
            ("A", 11, 10, 0),
            ("C", 12, 5, 1),
            ("D", 22, 6, 0),
            ("E", 23, 2, 1),
        ]
        .map(|(name, start_ns, dur_ns, depth)| insights_model::RawSlice {
            name_id: session.strings.intern(name),
            category_id: category,
            depth,
            start_ns,
            dur_ns,
            correlation_key: None,
        });
        session.tracks.push(Track::from_raw_slices(
            1,
            thread,
            TrackKind::Thread { tid: 1 },
            None,
            slices.into(),
        ));
        session.end_ns = 30;
        let session = Arc::new(session);
        for scope in [None, Some((4, 25))] {
            let eager = SessionAnalysis::new(&session, scope);
            let preview = SessionAnalysis::from_shared(session.clone(), scope);
            let prepared = SessionAnalysis::prepare_shared(session.clone(), scope);
            assert!(prepared.table.get().is_some());
            assert!(prepared.cached_call_tree().is_none());
            let (markers, exact) = prepared.best_markers();
            assert!(exact);
            assert!(Arc::ptr_eq(&markers, &prepared.exact_markers()));
            assert_eq!(markers, eager.markers());
            assert_eq!(markers, preview.exact_markers());
            assert_eq!(prepared.call_tree(), eager.call_tree());
            assert_eq!(prepared.bottom_up(), eager.bottom_up());
            assert_eq!(
                prepared.sample_profile().total_samples,
                eager.sample_profile().total_samples
            );
            if scope.is_none() {
                assert_eq!(
                    markers
                        .iter()
                        .map(|m| m.path.last().unwrap().as_str())
                        .collect::<Vec<_>>(),
                    ["A", "Z", "D", "C", "B", "E"]
                );
            }
            let raw = prepared.graph.to_marker_summaries(&session, None);
            for (node, &row) in prepared.table().index_by_node.iter().enumerate() {
                assert_eq!(markers[row], raw[node]);
            }
            std::thread::scope(|threads| {
                let worker = threads.spawn(|| preview.call_tree());
                assert_eq!(preview.markers(), markers);
                assert_eq!(worker.join().unwrap(), prepared.call_tree());
            });
        }
    }
}
