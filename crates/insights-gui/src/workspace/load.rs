//! A capture and all its derived data always change sides as one unit.
use insights_i18n::{t, tf};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::{AppPage, GPU_BUBBLE_THRESHOLD_NS, Workspace};
#[cfg(test)]
use crate::session::load_synthetic_demo;
use crate::session::{FrameSummaryStats, LoadedSession, load_session_with_options};
use gpui_kit::{App, Context, Window};
use insights_ingest::manifest::LinkedAsset;
use insights_model::{TraceSession, TrackId};
use insights_query::{
    GpuBubble, GpuBubbleReport, MarkerSummary, detect_gpu_bubbles, summarize_markers,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LoadTarget {
    Primary,
    Comparison,
    CompareBase,
    #[cfg(test)]
    Demo(usize, usize),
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

pub(crate) struct SessionSlot {
    pub session: Arc<TraceSession>,
    pub session_path: Option<PathBuf>,
    pub primary: Option<LinkedAsset>,
    pub manifest: Option<PathBuf>,
    pub linked_assets: Arc<Vec<LinkedAsset>>,
    pub resolutions: Arc<Vec<Option<insights_ingest::binding::Resolution>>>,
    pub markers: Arc<Vec<MarkerSummary>>,
    pub frame_stats: Arc<FrameSummaryStats>,
    pub gpu_bubbles: Arc<GpuGaps>,
    pub color_indices: Arc<Vec<u8>>,
}

impl SessionSlot {
    pub(super) fn new(loaded: LoadedSession, session_path: Option<PathBuf>) -> Self {
        let LoadedSession {
            session,
            primary,
            manifest,
            linked_assets,
        } = loaded;
        let mut markers = summarize_markers(&session);
        markers.sort_by_key(|marker| std::cmp::Reverse(marker.inclusive_time_ns));
        let color_indices = (0..session.strings.len())
            .map(|id| {
                crate::palette::name_color_index(session.strings.get(id as u32).unwrap_or_default())
            })
            .collect();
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
            markers: Arc::new(markers),
            frame_stats: Arc::new(FrameSummaryStats::from_session(&session)),
            gpu_bubbles: Arc::new(GpuGaps::new(detect_gpu_bubbles(
                &session,
                None,
                GPU_BUBBLE_THRESHOLD_NS,
            ))),
            session,
            session_path,
            primary,
            manifest,
            linked_assets,
            color_indices: Arc::new(color_indices),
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
        if side == Some(1) {
            self.comparison.as_ref().unwrap_or(&self.base)
        } else {
            &self.base
        }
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
        self.start_load(target, Some(path), false, cx);
    }
    pub(crate) fn reload_without_cache(&mut self, side: Option<usize>, cx: &mut Context<Self>) {
        let Some(path) = self.slot(side).session_path.clone() else {
            return;
        };
        let target = if side == Some(1) {
            LoadTarget::Comparison
        } else if self.page == AppPage::Compare {
            LoadTarget::CompareBase
        } else {
            LoadTarget::Primary
        };
        self.start_load(target, Some(path), true, cx);
    }
    #[cfg(test)]
    pub(super) fn load_demo(&mut self, slices: usize, frames: usize, cx: &mut Context<Self>) {
        self.start_load(LoadTarget::Demo(slices, frames), None, false, cx);
    }
    fn spawn_trace_load(&mut self, target: LoadTarget, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .add_filter(
                    t!("ui.load.trace_or_manifest"),
                    &[
                        "pftrace",
                        "perfetto-trace",
                        "pb",
                        "gz",
                        "json",
                        "csv",
                        "tracy",
                        "rgp",
                        "sqlite",
                        "sqlite3",
                        "nsys-rep",
                        "utrace",
                        "pix3",
                        "ngfx-gputrace",
                        "ngfx-capture",
                        "ngfx-bincap",
                        "wpix",
                        "rdc",
                    ],
                )
                .pick_file()
                .await;
            if let Some(handle) = picked {
                let _ = this.update(cx, |ws, cx| {
                    ws.start_load(target, Some(handle.path().to_owned()), false, cx)
                });
            }
        })
        .detach();
    }
    fn start_load(
        &mut self,
        target: LoadTarget,
        path: Option<PathBuf>,
        rdc_no_cache: bool,
        cx: &mut Context<Self>,
    ) {
        let side = usize::from(target == LoadTarget::Comparison);
        self.load_generation[side] += 1;
        let ticket = self.load_generation[side];
        self.status_message = None;
        self.pending_loads[side] = Some(path.as_ref().map_or_else(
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
        ));
        cx.notify();
        let options = insights_ingest::OpenOptions { rdc_no_cache };
        let task = cx.background_executor().spawn(async move {
            let loaded = match target {
                #[cfg(test)]
                LoadTarget::Demo(slices, frames) => load_synthetic_demo(slices, frames)?,
                _ => load_session_with_options(path.as_deref(), options)?,
            };
            Ok::<_, anyhow::Error>(SessionSlot::new(loaded, path))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.load_generation[side] != ticket {
                    return;
                }
                ws.pending_loads[side] = None;
                let slot = match result {
                    Ok(slot) => slot,
                    Err(err) => {
                        ws.status_message = Some(tf!(
                            "ui.load.could_not_load_trace",
                            err = format!("{:#}", err)
                        ));
                        cx.notify();
                        return;
                    }
                };
                if let Some(path) = slot.session_path.clone() {
                    let path = std::path::absolute(&path).unwrap_or(path);
                    ws.update_preferences(|prefs| prefs.record_recent_file(path), cx);
                }
                ws.evidence.reset();
                if target == LoadTarget::Comparison {
                    ws.comparison = Some(slot);
                    ws.recompute_search_matches(cx);
                } else {
                    ws.base = slot;
                    ws.has_loaded_session = true;
                    ws.reset_primary(cx);
                }
                let open_single = match target {
                    LoadTarget::Primary => true,
                    #[cfg(test)]
                    LoadTarget::Demo(..) => true,
                    _ => false,
                };
                ws.page = if open_single && ws.comparison.is_none() && ws.pending_loads[1].is_none()
                {
                    AppPage::Workspace
                } else {
                    AppPage::Compare
                };
                ws.reset_comparison(cx);
            });
        })
        .detach();
    }
    pub(super) fn reset_primary(&mut self, cx: &mut Context<Self>) {
        self.selection = None;
        self.selected_slice = None;
        self.active_time_range = None;
        self.scoped_markers = None;
        self.focus_generation += 1;
        self.panels
            .timeline
            .update(cx, |panel, cx| panel.sync_session(&self.base.session, cx));
        self.recompute_search_matches(cx);
        self.panels.notify_all(cx);
        App::notify(cx, self.settings.entity_id());
    }
    pub(crate) fn swap_comparison(&mut self, cx: &mut Context<Self>) {
        let Some(head) = self.comparison.as_mut() else {
            return;
        };
        if !self.has_loaded_session {
            return;
        }
        self.evidence.reset();
        std::mem::swap(&mut self.base, head);
        self.load_generation.iter_mut().for_each(|v| *v += 1);
        self.pending_loads = [None, None];
        self.reset_primary(cx);
        self.swap_pair(cx);
        self.status_message = Some(t!("ui.load.swapped_base_and_head").into());
    }
}

impl Workspace {
    pub(crate) fn save_capture_directory(&mut self, dir: &std::path::Path, cx: &mut Context<Self>) {
        self.status_message = Some(match insights_ingest::manifest::save_directory(dir, None) {
            Ok(file) => tf!("ui.load.saved", v = file.display()),
            Err(e) => tf!("ui.load.could_not_save_manifest", e = e),
        });
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
