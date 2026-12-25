//! Window shell, shared actions, session selection and docked workspaces.
use insights_i18n::{t, tf, tr};
mod commands;
mod docking;
mod evidence;
mod load;
mod pair;
mod session_menu;
mod toolbar;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::actions::*;
use crate::panels::WorkbenchPanels;
use crate::session::{LoadedSession, format_count, format_duration, format_source};
use crate::style;
use crate::theme::{UserPreferences, save_preferences};
use crate::views::{ComparePage, SettingsPage, SettingsSection};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::command::CommandState;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::theme::{ActiveTheme, Theme, ThemeMode};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::{
    Anchor, App, ClickEvent, Context, Entity, ExternalPaths, FocusHandle, Focusable, FontWeight,
    IntoElement, Render, Subscription, Window, div, prelude::*, px,
};
use insights_bridge::{ToolInstallation, ToolKind, discover_all};
use insights_ir::{StringId, TraceSession, Track, TrackDomain, TrackId};
use insights_query::{
    MarkerSummary,
    comparison::{Instance, representative},
    summarize_markers_in_range,
};

use crate::panels::{SummaryPanel, TimelinePanel};
use crate::views::CompareInspector;
use docking::Layouts;
pub(crate) use load::{GpuGaps, SessionSlot};
use pair::PairState;

/// Loads the initial sessions (or empty Welcome state when `source` is `None`)
/// and creates the workspace entity with its panels and views.
pub(crate) fn build_workspace(
    window: &mut Window,
    cx: &mut App,
    source: Option<&Path>,
    compare: Option<&Path>,
    prefs: UserPreferences,
) -> Entity<Workspace> {
    let workspace = cx.new(|cx| {
        Workspace::new(
            LoadedSession::from_session(TraceSession::empty()),
            false,
            None,
            None,
            prefs,
            window,
            cx,
        )
    });
    workspace.update(cx, |ws, cx| {
        ws.initialize(window, cx);
        if let Some(path) = source {
            ws.load_path(path.to_owned(), false, cx);
        }
        if let Some(path) = compare {
            ws.page = AppPage::Compare;
            ws.load_path(path.to_owned(), true, cx);
        }
    });
    workspace
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AppPage {
    Workspace,
    Compare,
    Settings,
}

pub(crate) const GPU_BUBBLE_THRESHOLD_NS: u64 = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MarkerKey {
    pub domain: TrackDomain,
    pub path: Vec<String>,
}

/// Specific slice instance clicked on the timeline or focused from a table.
#[derive(Clone, Debug)]
pub(crate) struct SelectedSlice {
    pub(crate) domain: TrackDomain,
    pub(crate) track_id: TrackId,
    pub(crate) track_name: String,
    pub(crate) depth: u16,
    pub(crate) slice_index: usize,
    pub(crate) name: String,
    pub(crate) start_ns: u64,
    pub(crate) dur_ns: u64,
    pub(crate) marker_path: Vec<String>,
}

impl SelectedSlice {
    pub(crate) fn from_hit(session: &TraceSession, hit: Instance) -> Option<Self> {
        let track = session.tracks.iter().find(|t| t.id == hit.track_id)?;
        let slice = track.slice(hit.depth, hit.slice_index)?;
        let name = session.strings.get(slice.name_id)?.to_owned();
        Some(Self {
            domain: track.domain(),
            track_id: hit.track_id,
            track_name: session
                .strings
                .get(track.name_id)
                .unwrap_or(t!("ui.common.track"))
                .to_owned(),
            depth: hit.depth,
            slice_index: hit.slice_index,
            marker_path: resolve_marker_path(
                session,
                track,
                hit.depth,
                slice.start_ns,
                slice.end_ns(),
                &name,
            ),
            name,
            start_ns: slice.start_ns,
            dur_ns: slice.dur_ns,
        })
    }
    pub(crate) fn key(&self) -> MarkerKey {
        MarkerKey {
            domain: self.domain,
            path: self.marker_path.clone(),
        }
    }

    pub(crate) fn end_ns(&self) -> u64 {
        self.start_ns.saturating_add(self.dur_ns)
    }
}

pub(crate) struct Workspace {
    pub(crate) panels: WorkbenchPanels,
    pub(crate) prefs: UserPreferences,
    pub(crate) base: SessionSlot,
    pub(crate) comparison: Option<SessionSlot>,
    pub(crate) pair: PairState,
    pub(crate) regressions: Entity<SummaryPanel>,
    pub(crate) compare_inspector: Entity<CompareInspector>,
    layouts: Option<Layouts>,
    title_inset: gpui_kit::Pixels,
    command: Entity<CommandState>,
    commands_open: bool,
    load_generation: [u64; 2],
    pending_loads: [Option<String>; 2],
    focus_generation: u64,
    search_generation: u64,
    #[cfg(feature = "ui-perf")]
    show_performance: bool,
    /// Discovered vendor tools cached once at startup (updated via Rescan).
    evidence: evidence::EvidenceState,
    pub(crate) bridge_tools: std::rc::Rc<Vec<ToolInstallation>>,
    /// False when started without a trace argument (displays the Welcome screen).
    pub(crate) has_loaded_session: bool,
    /// Optional time range `(start_ns, end_ns)` scoping Summary and Call Tree aggregations.
    pub(crate) active_time_range: Option<(u64, u64)>,
    /// Cached summaries scoped to `active_time_range` (computed on demand).
    pub(crate) scoped_markers: Option<Arc<Vec<MarkerSummary>>>,
    /// Active domain filter (`None` = All, `Some(Gpu)` / `Some(Cpu)`).
    pub(crate) domain_filter: Option<TrackDomain>,
    pub(crate) page: AppPage,
    /// Single-capture selection. The pair owns a separate selection and two instances.
    pub(crate) selection: Option<MarkerKey>,
    /// Specific slice instance metadata when selected from Timeline or focused.
    pub(crate) selected_slice: Option<SelectedSlice>,
    /// Whether the left Activity Rail is visible.
    pub(crate) sidebar_visible: bool,
    /// Inline Ctrl+F slice search input state.
    pub(crate) search_input: Entity<InputState>,
    /// Lowercased active slice search query (empty when inactive).
    pub(crate) search_query: String,
    // Interner IDs and timestamps are local to one capture.
    pub(crate) search_matching_ids: [Arc<HashSet<StringId>>; 2],
    search_matches: [Vec<Instance>; 2],
    search_task: Option<gpui_kit::Task<()>>,
    pending_search_step: Option<isize>,
    /// Current jump index inside `search_matches`.
    pub(crate) search_cursor: Option<usize>,
    _subscriptions: Vec<Subscription>,
    pub(crate) status_message: Option<String>,
    compare: Entity<ComparePage>,
    settings: Entity<SettingsPage>,
    focus: FocusHandle,
}

impl Workspace {
    #[allow(clippy::too_many_arguments)]
    fn new(
        loaded: LoadedSession,
        has_loaded_session: bool,
        comparison: Option<SessionSlot>,
        session_path: Option<PathBuf>,
        prefs: UserPreferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace = cx.weak_entity();
        let base = SessionSlot::new(loaded, session_path);
        let panels = WorkbenchPanels::new(workspace.clone(), &base.session, window, cx);
        let pair = PairState::new(&base, comparison.as_ref(), cx);
        let page = if comparison.is_some() {
            AppPage::Compare
        } else {
            AppPage::Workspace
        };
        let bridge_tools = std::rc::Rc::new(discover_all());
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("ui.workspace.search_slices")));
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                // Enter can emit Change again without editing the text. Preserve
                // the pending jump and current results for the same query.
                InputEvent::Change
                    if this.search_input.read(cx).value().trim().to_lowercase()
                        != this.search_query =>
                {
                    this.recompute_search_matches(cx)
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                InputEvent::PressEnter { shift, .. } => {
                    this.step_search(if *shift { -1 } else { 1 }, cx);
                }
                _ => {}
            },
        );
        Self {
            panels,
            prefs,
            base,
            comparison,
            pair,
            bridge_tools,
            evidence: Default::default(),
            compare_inspector: cx.new(|cx| CompareInspector::new(workspace.clone(), cx)),
            regressions: cx.new(|cx| SummaryPanel::regressions(workspace.clone(), window, cx)),
            layouts: None,
            title_inset: px(0.),
            commands_open: false,
            command: cx.new(|cx| CommandState::new(window, cx)),
            load_generation: [0; 2],
            pending_loads: Default::default(),
            focus_generation: 0,
            search_generation: 0,
            #[cfg(feature = "ui-perf")]
            show_performance: false,
            has_loaded_session,
            active_time_range: None,
            scoped_markers: None,
            domain_filter: None,
            page,
            selection: None,
            selected_slice: None,
            sidebar_visible: true,
            search_input,
            search_query: String::new(),
            search_matching_ids: Default::default(),
            search_task: None,
            pending_search_step: None,
            search_matches: Default::default(),
            search_cursor: None,
            _subscriptions: vec![search_sub],
            status_message: None,
            compare: cx.new(|cx| ComparePage::new(workspace.clone(), window, cx)),
            settings: cx.new(|cx| SettingsPage::new(workspace, cx)),
            focus: cx.focus_handle(),
        }
    }

    fn initialize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.init_layouts(window, cx);
        self.init_pair(cx);
        self.focus.focus(window, cx);
    }
    pub(crate) fn timeline(&self) -> Entity<TimelinePanel> {
        if self.page == AppPage::Compare && self.comparison.is_some() {
            self.pair.timelines[self.pair.active].clone()
        } else {
            self.panels.timeline.clone()
        }
    }

    /// Returns marker summaries for the active scope (time-range clipped if set, otherwise full session).
    pub(crate) fn active_markers(&self) -> Arc<Vec<MarkerSummary>> {
        if self.active_time_range.is_some() {
            self.scoped_markers.clone().unwrap_or_default()
        } else {
            self.base.markers.clone()
        }
    }

    pub(crate) fn clear_time_range(&mut self, cx: &mut Context<Self>) {
        self.panels
            .timeline
            .update(cx, |panel, cx| panel.clear_measure(cx));
        self.set_active_time_range(None, cx);
    }

    /// Scopes Summary and Call Tree aggregations to `range` (or clears the scope when `None`).
    pub(crate) fn set_active_time_range(
        &mut self,
        range: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) {
        let normalized = range.and_then(|(a, b)| {
            let lo = a.min(b);
            let hi = a.max(b);
            (hi > lo).then_some((lo, hi))
        });
        if self.active_time_range == normalized {
            return;
        }
        self.active_time_range = normalized;
        self.scoped_markers = None;
        if let Some(range) = normalized {
            let session = self.base.session.clone();
            let task = cx.background_executor().spawn(async move {
                let rows = summarize_markers_in_range(&session, Some(range), None);
                (session, rows)
            });
            cx.spawn(async move |this, cx| {
                let (session, rows) = task.await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.active_time_range == Some(range)
                        && Arc::ptr_eq(&session, &ws.base.session)
                    {
                        ws.scoped_markers = Some(Arc::new(rows));
                        ws.panels.notify_all(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        App::notify(cx, self.panels.inspector.entity_id());
        App::notify(cx, self.panels.summary.entity_id());
        App::notify(cx, self.panels.call_tree.entity_id());
        App::notify(cx, self.panels.bottom_up.entity_id());
        cx.notify();
    }

    /// Filters Summary and Call Tree rows by `TrackDomain` (`None` = All).
    pub(crate) fn set_domain_filter(
        &mut self,
        filter: Option<TrackDomain>,
        cx: &mut Context<Self>,
    ) {
        if self.domain_filter == filter {
            return;
        }
        self.domain_filter = filter;
        App::notify(cx, self.panels.summary.entity_id());
        App::notify(cx, self.panels.call_tree.entity_id());
        App::notify(cx, self.panels.bottom_up.entity_id());
        cx.notify();
    }

    /// Switches the visible page and redraws.
    pub(crate) fn navigate(&mut self, page: AppPage, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands_open {
            self.close_commands(window, cx);
        }
        if self.page == AppPage::Settings && page != self.page {
            self.focus.focus(window, cx);
        }
        if self.page != page {
            self.focus_generation += 1;
            self.search_cursor = None;
            self.pending_search_step = None;
        }
        self.page = page;
        cx.notify();
    }

    fn open_settings(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(AppPage::Settings, window, cx);
        self.settings.update(cx, |page, cx| {
            page.jump_to(section, window, cx);
            cx.notify();
        });
    }

    pub(crate) fn select_marker(&mut self, key: MarkerKey, cx: &mut Context<Self>) {
        self.focus_generation += 1;
        self.selection = Some(key);
        self.selected_slice = None;
        self.panels.notify_all(cx);
        cx.notify();
    }
    pub(crate) fn select_slice_instance(&mut self, slice: SelectedSlice, cx: &mut Context<Self>) {
        self.focus_generation += 1;
        self.selection = Some(slice.key());
        self.selected_slice = Some(slice);
        self.panels.notify_all(cx);
        cx.notify();
    }
    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.focus_generation += 1;
        self.selection = None;
        self.selected_slice = None;
        self.panels.notify_all(cx);
        cx.notify();
    }
    pub(crate) fn focus_marker(
        &mut self,
        domain: TrackDomain,
        path: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let key = MarkerKey { domain, path };
        self.select_marker(key.clone(), cx);
        let generation = self.focus_generation;
        let session = self.base.session.clone();
        let range = self.active_time_range;
        let job = cx.background_executor().spawn(async move {
            let hit = representative(&session, domain, &key.path, None, range)?;
            SelectedSlice::from_hit(&session, hit)
        });
        cx.spawn(async move |this, cx| {
            if let Some(slice) = job.await {
                let _ = this.update(cx, |ws, cx| {
                    if ws.focus_generation == generation && ws.active_time_range == range {
                        ws.focus_instance(slice, cx);
                    }
                });
            }
        })
        .detach();
    }
    fn focus_instance(&mut self, slice: SelectedSlice, cx: &mut Context<Self>) {
        self.page = AppPage::Workspace;
        self.panels.timeline.update(cx, |panel, cx| {
            panel.reveal(&self.base.session, &slice);
            panel.focus_range(slice.start_ns, slice.end_ns(), cx);
        });
        self.select_slice_instance(slice, cx);
    }
    pub(crate) fn focus_slice(
        &mut self,
        track_id: TrackId,
        depth: u16,
        slice_index: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(slice) = SelectedSlice::from_hit(
            &self.base.session,
            Instance {
                track_id,
                depth,
                slice_index,
                start_ns: 0,
            },
        ) {
            self.focus_instance(slice, cx)
        }
    }
    fn analysis_visible(&self) -> bool {
        self.has_loaded_session
            && match self.page {
                AppPage::Workspace => true,
                AppPage::Compare => self.comparison.is_some(),
                AppPage::Settings => false,
            }
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.analysis_visible() {
            if !self.commands_open {
                self.open_commands(window, cx);
            }
            return;
        }
        if self.commands_open {
            self.close_commands(window, cx);
        }
        self.search_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn search_count(&self) -> usize {
        self.search_matches[0].len()
            + if self.page == AppPage::Compare {
                self.search_matches[1].len()
            } else {
                0
            }
    }
    fn invalidate_search_views(&self, cx: &mut App) {
        App::notify(cx, self.panels.timeline.entity_id());
        for panel in &self.pair.timelines {
            App::notify(cx, panel.entity_id())
        }
    }
    pub(crate) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.recompute_search_matches(cx);
        self.focus.focus(window, cx);
    }
    pub(crate) fn recompute_search_matches(&mut self, cx: &mut Context<Self>) {
        self.search_generation += 1;
        self.search_task.take();
        self.pending_search_step = None;
        self.search_query = self.search_input.read(cx).value().trim().to_lowercase();
        self.search_cursor = None;
        self.search_matches = Default::default();
        self.search_matching_ids = Default::default();
        self.invalidate_search_views(cx);
        cx.notify();
        if self.search_query.is_empty() {
            return;
        }
        let sessions = [
            Some(self.base.session.clone()),
            self.comparison.as_ref().map(|s| s.session.clone()),
        ];
        let query = self.search_query.clone();
        let generation = self.search_generation;
        self.search_task = Some(cx.spawn(async move |this, cx| {
            // Coalesce keystrokes before walking large lanes. A new query drops this task.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(45))
                .await;
            let results = cx
                .background_executor()
                .spawn(async move {
                    sessions.map(|slot| {
                        let Some(session) = slot else {
                            return Default::default();
                        };
                        let ids: HashSet<_> =
                            session.strings.matching_ids(&query).into_iter().collect();
                        let mut hits = Vec::new();
                        if !ids.is_empty() {
                            for track in &session.tracks {
                                for (d, lane) in track.lanes.iter().enumerate() {
                                    let Ok(depth) = u16::try_from(d) else { break };
                                    for (slice_index, slice) in lane.slices.iter().enumerate() {
                                        if ids.contains(&slice.name_id) {
                                            hits.push(Instance {
                                                start_ns: slice.start_ns,
                                                track_id: track.id,
                                                depth,
                                                slice_index,
                                            });
                                        }
                                    }
                                }
                            }
                            hits.sort_unstable();
                        }
                        (Arc::new(ids), hits)
                    })
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if generation != ws.search_generation {
                    return;
                }
                for (side, (ids, hits)) in results.into_iter().enumerate() {
                    ws.search_matches[side] = hits;
                    ws.search_matching_ids[side] = ids;
                }
                ws.search_task.take();
                if let Some(step) = ws.pending_search_step.take() {
                    ws.step_search(step, cx);
                }
                ws.invalidate_search_views(cx);
                cx.notify();
            });
        }));
    }
    pub(crate) fn step_search(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.analysis_visible() {
            return;
        }
        if self.search_task.is_some() {
            self.pending_search_step = Some(delta);
            return;
        }
        let n = self.search_count();
        if n == 0 {
            return;
        }
        let current = self
            .search_cursor
            .map_or(if delta > 0 { -1 } else { 0 }, |v| v as isize);
        let i = (current + delta).rem_euclid(n as isize) as usize;
        self.search_cursor = Some(i);
        let base_count = self.search_matches[0].len();
        let side = usize::from(i >= base_count);
        let hit = self.search_matches[side][i - side * base_count];
        if self.page == AppPage::Compare && self.comparison.is_some() {
            let session = &self.slot(Some(side)).session;
            if let Some(slice) = SelectedSlice::from_hit(session, hit) {
                self.pair.timelines[side].update(cx, |panel, cx| {
                    panel.reveal(session, &slice);
                    panel.focus_range(slice.start_ns, slice.end_ns(), cx);
                });
                self.pick_pair(side, Some(slice), cx);
            }
        } else {
            self.focus_slice(hit.track_id, hit.depth, hit.slice_index, cx)
        }
    }

    pub(crate) fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let light = cx.theme().is_dark();
        self.update_preferences(|prefs| prefs.set_light(light), cx);
    }

    pub(crate) fn refresh_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::apply_language(self.prefs.language);
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(t!("ui.workspace.search_slices"), window, cx)
        });
        for table in [&self.panels.summary, &self.regressions] {
            table.update(cx, |panel, cx| panel.refresh_language(window, cx));
        }
        self.evidence.refresh_language(window, cx);
        self.status_message = None;
        cx.refresh_windows();
    }

    /// Updates persisted preferences, applies theme changes immediately, and repaints panels.
    pub(crate) fn update_preferences(
        &mut self,
        mutate: impl FnOnce(&mut UserPreferences),
        cx: &mut Context<Self>,
    ) {
        let was_light = self.prefs.is_light();
        let defaults = (
            self.prefs.default_inspector_open,
            self.prefs.default_bottom_open,
        );
        mutate(&mut self.prefs);
        self.update_panel_defaults(defaults, cx);
        self.prefs = self.prefs.clone().normalized();
        if !cfg!(test)
            && let Err(error) = save_preferences(&self.prefs)
        {
            eprintln!("failed to save preferences: {error:#}");
        }
        let now_light = self.prefs.is_light();
        if now_light != was_light || cx.theme().is_dark() == now_light {
            Theme::change(
                if now_light {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                },
                None,
                cx,
            );
        }
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        App::notify(cx, self.settings.entity_id());
        cx.notify();
    }

    /// Layered Escape dismissal: search → measurement / scoped range → selection.
    pub(crate) fn escape_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands_open {
            self.close_commands(window, cx);
            return;
        }
        if !self.analysis_visible() {
            return;
        }
        if !self.search_query.is_empty() || self.search_count() > 0 {
            self.clear_search(window, cx);
            return;
        }
        if self.page == AppPage::Compare {
            if !self.escape_pair(cx) {
                self.focus.focus(window, cx);
            }
            return;
        }
        let has_measure = self.panels.timeline.read(cx).has_measure();
        if has_measure || self.active_time_range.is_some() {
            self.clear_time_range(cx);
            return;
        }
        if self.selection.is_some() || self.selected_slice.is_some() {
            self.clear_selection(cx);
            return;
        }
        self.focus.focus(window, cx);
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        cx.notify();
    }

    pub(crate) fn choose_tool_path(&self, kind: ToolKind, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(tf!("ui.workspace.choose", v = kind.display_name()))
                .pick_file()
                .await
            {
                let _ = this.update(cx, |ws, cx| ws.set_tool_path(kind, Some(file.path()), cx));
            }
        })
        .detach();
    }

    pub(crate) fn set_tool_path(
        &mut self,
        kind: ToolKind,
        path: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        match insights_bridge::set_path(kind, path) {
            Ok(()) => self.rescan_bridge_tools(cx),
            Err(error) => {
                self.status_message = Some(error.to_string());
                cx.notify();
            }
        }
    }

    /// Re-scans `PATH` and environment overrides for external vendor analysis tools.
    pub(crate) fn rescan_bridge_tools(&mut self, cx: &mut Context<Self>) {
        let tools = discover_all();
        let count = tools.len();
        self.bridge_tools = std::rc::Rc::new(tools);
        self.status_message = Some(tf!(
            "ui.workspace.tool_scan_complete_detected",
            count = count
        ));
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        App::notify(cx, self.settings.entity_id());
        cx.notify();
    }
}

/// Builds the enclosing marker path for a slice inside `track` at `(depth, start_ns, end_ns)`.
pub(crate) fn resolve_marker_path(
    session: &TraceSession,
    track: &Track,
    depth: u16,
    start_ns: u64,
    end_ns: u64,
    leaf_name: &str,
) -> Vec<String> {
    let mut path = Vec::with_capacity(depth as usize + 1);
    let mut cur_start = start_ns;
    let mut cur_end = end_ns;
    for d in (0..depth as usize).rev() {
        let Some(parent_lane) = track.lanes.get(d) else {
            break;
        };
        let range = parent_lane.interval_range(cur_start, cur_end.max(cur_start.saturating_add(1)));
        let found = parent_lane.slices[range]
            .iter()
            .find(|s| s.start_ns <= cur_start && s.end_ns() >= cur_end);
        if let Some(parent) = found
            && let Some(name) = session.strings.get(parent.name_id)
        {
            path.push(name.to_owned());
            cur_start = parent.start_ns;
            cur_end = parent.end_ns();
        } else {
            break;
        }
    }
    path.reverse();
    path.push(leaf_name.to_owned());
    path
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Workspace {
    fn render_activity_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = style::ChromeStyle::new(cx.theme());
        let item = |id: &'static str, page: Option<AppPage>, icon, label: &'static str| {
            let active = page == Some(self.page);
            let marked = page == Some(AppPage::Compare) && self.comparison.is_some();
            let icon = div()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded(style::SURFACE_RADIUS)
                .text_color(colors.secondary)
                .when(active, |el| {
                    el.bg(colors.selected).text_color(colors.accent)
                })
                .when(!active, |el| {
                    el.group_hover(id, |s| s.bg(colors.hover).text_color(colors.text))
                })
                .child(Icon::new(icon).size(px(18.)))
                .when(marked, |el| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(3.))
                            .top(px(3.))
                            .size(px(6.))
                            .rounded_full()
                            .bg(colors.accent),
                    )
                });
            div()
                .group(id)
                .relative()
                .flex_shrink_0()
                .w(style::RAIL_WIDTH)
                .h(px(40.))
                .child(
                    Button::new(id)
                        .ghost()
                        .size_full()
                        .p_0()
                        .bg(gpui_kit::transparent_black())
                        .when(page.is_some(), |button| button.aria_selected(active))
                        .accessibility_label(label)
                        .tooltip(label)
                        .child(icon)
                        .on_click(cx.listener(move |ws, _, window, cx| match page {
                            Some(AppPage::Settings) => {
                                ws.open_settings(SettingsSection::Preferences, window, cx)
                            }
                            Some(page) => ws.navigate(page, window, cx),
                            None => ws.toggle_theme(cx),
                        })),
                )
                .when(active, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(1.))
                            .top(px(11.))
                            .w(px(3.))
                            .h(px(18.))
                            .rounded(px(1.5))
                            .bg(colors.accent),
                    )
                })
        };
        let dark = cx.theme().is_dark();
        div()
            .relative()
            .w(style::RAIL_WIDTH)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .py_1p5()
            .gap_1()
            .bg(colors.bar)
            // Overlay the separator so it cannot shift the icon center by half a pixel.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(1.))
                    .bg(colors.border),
            )
            .child(item(
                "rail-timeline",
                Some(AppPage::Workspace),
                IconName::SquareActivity,
                t!("ui.workspace.timeline_ctrl_1"),
            ))
            .child(item(
                "rail-compare",
                Some(AppPage::Compare),
                IconName::GitCompare,
                t!("ui.workspace.compare_ctrl_2"),
            ))
            .child(div().flex_1())
            .child(item(
                "toggle-theme-btn",
                None,
                if dark { IconName::Sun } else { IconName::Moon },
                if dark {
                    t!("ui.workspace.switch_to_light_theme")
                } else {
                    t!("ui.workspace.switch_to_dark_theme")
                },
            ))
            .child(item(
                "rail-settings",
                Some(AppPage::Settings),
                IconName::Settings,
                t!("ui.workspace.settings_ctrl"),
            ))
    }

    fn render_welcome(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::scroll::ScrollableElement;
        let theme = style::ChromeStyle::panel_theme(cx.theme());
        let colors = style::ChromeStyle::new(cx.theme());
        let prompt = self
            .pending_loads
            .iter()
            .flatten()
            .next()
            .cloned()
            .unwrap_or_else(|| t!("ui.workspace.drop_a_trace_or_manifest_here_or").into());
        let accent = colors.accent;
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(30.))
                    .rounded(style::SURFACE_RADIUS)
                    .bg(colors.selected)
                    .child(Icon::new(IconName::Activity).size_5().text_color(accent)),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Echo Insights"),
            );
        let buttons = div().flex().gap_2().child(
            style::button("welcome-open-trace")
                .primary()
                .icon(IconName::FolderOpen)
                .label(t!("ui.common.open_trace"))
                .on_click(cx.listener(|this, _, window, cx| this.open_trace(false, window, cx))),
        );
        let drop_area = div()
            .id("drop-capture")
            .flex_shrink_0()
            .p(style::INSET)
            .flex()
            .flex_col()
            .gap_2()
            .items_center()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .drag_over::<ExternalPaths>(move |s, _, _, _| {
                s.bg(accent.opacity(0.08)).border_color(accent)
            })
            .child(title)
            .child(
                div()
                    .text_size(style::TEXT)
                    .text_color(theme.muted_foreground)
                    .max_w_full()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(prompt),
            )
            .child(buttons);
        let recent = self
            .prefs
            .recent_files
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, path)| {
                let filename = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let folder = path.parent().unwrap_or(Path::new("")).display().to_string();
                let extension = path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_uppercase();
                let badge = div()
                    .text_size(style::DETAIL)
                    .w(px(62.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(accent)
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(extension);
                let file = div()
                    .w(px(196.))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis_middle()
                    .child(filename);
                let directory = div()
                    .flex_1()
                    .min_w_0()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(style::DETAIL)
                    .text_color(theme.muted_foreground)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis_middle()
                    .child(folder);
                div()
                    .id(("recent-file", i))
                    .h(style::ROW)
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .cursor_pointer()
                    .rounded(style::BUTTON_RADIUS)
                    .hover(|s| s.bg(theme.accent))
                    .tooltip({
                        let full = path.display().to_string();
                        move |window, cx| {
                            style::tooltip(full.clone(), cx.theme())
                                .max_w(px(540.))
                                .build(window, cx)
                        }
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.load_path(path.clone(), false, cx)
                    }))
                    .child(badge)
                    .child(file)
                    .child(directory)
            });
        let content = div()
            .w(px(548.))
            .max_h_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(drop_area)
            .when(!self.prefs.recent_files.is_empty(), |el| {
                el.child(style::panel_label(&theme, t!("ui.common.recent_files")))
                    .child(
                        div()
                            .id("recent-list")
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .children(recent),
                    )
            });
        div()
            .id("welcome")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme.background)
            .child(content)
    }

    fn render_status_bar(
        &mut self,
        _window_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = style::ChromeStyle::panel_theme(cx.theme());
        let colors = style::ChromeStyle::new(cx.theme());
        let time_unit = self.prefs.time_unit;
        let duration_ns = self
            .base
            .session
            .end_ns
            .saturating_sub(self.base.session.start_ns) as f64;
        let compare = self.page == AppPage::Compare;
        let selection_path = match self.page {
            AppPage::Workspace => self.selection.as_ref(),
            AppPage::Compare => self.pair.selected.as_ref(),
            AppPage::Settings => None,
        }
        .map(|key| format!("{} · {}", tr(key.domain.label()), key.path.join(" / ")));
        let context_text = if let Some(msg) = self
            .status_message
            .clone()
            .or_else(|| self.pending_loads.iter().flatten().next().cloned())
        {
            msg
        } else if compare {
            if self.pair.loading {
                t!("ui.workspace.computing_comparison").into()
            } else if self.pair.locating {
                t!("ui.workspace.locating_representative_slices").into()
            } else if self.pair.scope.is_some() {
                t!("ui.workspace.shared_selection").into()
            } else if self.pair.anchors.is_none() {
                t!("ui.workspace.independent_captures").into()
            } else if self.pair.locked {
                t!("ui.workspace.manual_alignment").into()
            } else {
                t!("ui.workspace.full_captures_marker_start").into()
            }
        } else if !self.has_loaded_session {
            t!("ui.workspace.ready").into()
        } else {
            format!(
                "{} · {}",
                format_source(self.base.session.source_format),
                format_duration(duration_ns, time_unit)
            )
        };
        let fps_text = if self.base.frame_stats.frame_count > 0 {
            format!(" · {:.1} fps", self.base.frame_stats.avg_fps)
        } else {
            String::new()
        };
        let shortcuts_groups: Vec<(&'static str, Vec<(&'static str, &'static str)>)> = vec![
            (
                t!("ui.common.timeline"),
                vec![
                    (
                        t!("ui.workspace.scroll_ctrl_scroll"),
                        t!("ui.workspace.zoom_around_cursor"),
                    ),
                    (
                        t!("ui.workspace.left_drag_middle_drag"),
                        t!("ui.workspace.pan_horizontally"),
                    ),
                    (
                        t!("ui.workspace.two_finger_swipe_x"),
                        t!("ui.workspace.pan_horizontally"),
                    ),
                    (
                        t!("ui.workspace.track_column_scroll"),
                        t!("ui.workspace.scroll_tracks_vertically"),
                    ),
                    (
                        t!("ui.workspace.shift_drag"),
                        t!("ui.workspace.measure_time_range"),
                    ),
                    (
                        t!("ui.workspace.double_click_slice"),
                        t!("ui.workspace.focus_slice_range"),
                    ),
                    ("W / S · A / D · F", t!("ui.workspace.zoom_pan_fit_all")),
                ],
            ),
            (
                t!("ui.common.workspace"),
                vec![
                    ("Ctrl+Shift+P", t!("ui.workspace.commands_layouts")),
                    ("Ctrl+Enter", t!("ui.common.open_associated_capture")),
                    ("Ctrl+Shift+C", t!("ui.common.copy_debug_context")),
                    (
                        "Ctrl+F / F3 / Shift+F3",
                        t!("ui.workspace.find_step_slices"),
                    ),
                    ("Esc", t!("ui.workspace.clear_search_measure_selection")),
                    (
                        "Ctrl+B / Ctrl+J / Ctrl+I",
                        t!("ui.workspace.toggle_sidebar_drawer_inspector"),
                    ),
                    (
                        "Ctrl+1 / 2 · Ctrl+,",
                        t!("ui.workspace.switch_views_settings"),
                    ),
                    (
                        "Ctrl+O / Ctrl+Shift+O",
                        t!("ui.workspace.open_trace_compare"),
                    ),
                ],
            ),
        ];

        div()
            .h(style::CONTROL)
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px(style::INSET)
            .bg(colors.bar)
            .border_t_1()
            .border_color(colors.border)
            .text_size(style::DETAIL)
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(context_text),
                    )
                    .when_some(selection_path, |this, path| {
                        this.child(
                            div()
                                .max_w(px(320.))
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(theme.cyan)
                                .child(format!("◈ {path}")),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .whitespace_nowrap()
                            .child(if compare && let Some(head) = &self.comparison {
                                tf!(
                                    "ui.workspace.base_f_head_f",
                                    p0 = self.base.session.frames.len(),
                                    p1 = format_duration(duration_ns, time_unit),
                                    p2 = head.session.frames.len(),
                                    p3 = format_duration(
                                        head.session.end_ns.saturating_sub(head.session.start_ns)
                                            as f64,
                                        time_unit
                                    )
                                )
                            } else if self.has_loaded_session {
                                tf!(
                                    "ui.workspace.slices_tracks_frames",
                                    p0 = format_count(self.base.session.total_slice_count() as u64),
                                    p1 = self.base.session.tracks.len(),
                                    p2 = self.base.session.frames.len(),
                                    fps_text = fps_text
                                )
                            } else {
                                t!("ui.workspace.ctrl_shift_p_commands").to_owned()
                            }),
                    )
                    .child(
                        style::floating(Popover::new("shortcuts-popover"), &theme)
                            .p_2()
                            .anchor(Anchor::BottomRight)
                            .trigger(
                                Button::new("shortcuts-help-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::CircleQuestionMark)
                                    .tooltip(t!("ui.workspace.keyboard_mouse_shortcuts")),
                            )
                            .content(move |_, _, cx| {
                                let t = style::ChromeStyle::panel_theme(cx.theme());
                                div().w(px(320.)).flex().flex_col().gap_2().children(
                                    shortcuts_groups.iter().map(|(heading, items)| {
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(style::DETAIL)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.muted_foreground)
                                                    .child(*heading),
                                            )
                                            .children(items.iter().map(|(key, desc)| {
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_2()
                                                    .text_size(style::DETAIL)
                                                    .child(
                                                        div()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded(t.radius)
                                                            .bg(t.muted)
                                                            .font_family(t.mono_font_family.clone())
                                                            .text_size(style::DETAIL)
                                                            .text_color(t.foreground)
                                                            .whitespace_nowrap()
                                                            .child(*key),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(t.muted_foreground)
                                                            .text_right()
                                                            .whitespace_nowrap()
                                                            .child(*desc),
                                                    )
                                            }))
                                    }),
                                )
                            }),
                    ),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let window_width = f32::from(window.viewport_size().width);
        let content = match self.page {
            AppPage::Workspace if !self.has_loaded_session => {
                self.render_welcome(cx).into_any_element()
            }
            AppPage::Compare if !self.has_loaded_session || self.comparison.is_none() => {
                self.compare.clone().into_any_element()
            }
            AppPage::Workspace | AppPage::Compare => self.dock_content(window, cx),
            AppPage::Settings => self.settings.clone().into_any_element(),
        };
        div()
            .id("app-shell")
            .key_context(WORKSPACE_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(theme.background)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(first) = paths.paths().first() {
                    this.load_path(first.clone(), false, cx);
                    if let Some(second) = paths.paths().get(1) {
                        this.load_path(second.clone(), true, cx);
                    }
                }
            }))
            .on_action(
                cx.listener(|this, _: &OpenTrace, window, cx| this.open_trace(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenComparison, window, cx| {
                    this.open_trace(true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &OpenCompareBase, window, cx| {
                this.open_compare_base(window, cx)
            }))
            .on_action(cx.listener(|this, _: &SwapComparison, _, cx| this.swap_comparison(cx)))
            .on_action(cx.listener(|this, _: &RescanTools, _, cx| this.rescan_bridge_tools(cx)))
            .on_action(
                cx.listener(|this, _: &FocusSearch, window, cx| this.focus_search(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SearchNext, _, cx| this.step_search(1, cx)))
            .on_action(cx.listener(|this, _: &SearchPrev, _, cx| this.step_search(-1, cx)))
            .on_action(
                cx.listener(|this, _: &EscapeDismiss, window, cx| this.escape_dismiss(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ToggleTheme, _, cx| this.toggle_theme(cx)))
            .on_action(cx.listener(|this, _: &GoWorkspace, window, cx| {
                this.navigate(AppPage::Workspace, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GoCompare, window, cx| {
                this.navigate(AppPage::Compare, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GoSettings, window, cx| {
                this.open_settings(SettingsSection::Preferences, window, cx)
            }))
            .when(self.analysis_visible(), |shell| {
                shell
                    .on_action(cx.listener(|this, _: &ToggleInspector, window, cx| {
                        this.toggle_inspector(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &ToggleBottomDrawer, window, cx| {
                        this.toggle_bottom_drawer(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &TimelineZoomIn, _, cx| {
                        this.timeline().update(cx, |panel, cx| panel.zoom(0.7, cx));
                    }))
                    .on_action(cx.listener(|this, _: &TimelineZoomOut, _, cx| {
                        this.timeline().update(cx, |panel, cx| panel.zoom(1.4, cx));
                    }))
                    .on_action(cx.listener(|this, _: &TimelinePanLeft, _, cx| {
                        this.timeline()
                            .update(cx, |panel, cx| panel.pan_fraction(-0.2, cx));
                    }))
                    .on_action(cx.listener(|this, _: &TimelinePanRight, _, cx| {
                        this.timeline()
                            .update(cx, |panel, cx| panel.pan_fraction(0.2, cx));
                    }))
                    .on_action(cx.listener(|this, _: &TimelineReset, _, cx| {
                        this.timeline().update(cx, |panel, cx| panel.reset(cx));
                    }))
            })
            .on_action(
                cx.listener(|this, _: &ShowCommands, window, cx| this.open_commands(window, cx)),
            )
            .on_action(cx.listener(|this, action: &WorkbenchCommand, window, cx| {
                this.run_command(*action, window, cx)
            }))
            .child(self.render_toolbar(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .when(self.sidebar_visible, |this| {
                        this.child(self.render_activity_rail(cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .overflow_hidden()
                            .child(content),
                    ),
            )
            .child(self.render_status_bar(window_width, cx))
            .when(self.commands_open, |el| el.child(self.render_commands(cx)))
            .map(|el| {
                #[cfg(feature = "ui-perf")]
                if self.show_performance {
                    return el.child(gpui_fps::fps_monitor(window, cx));
                }
                el
            })
    }
}
