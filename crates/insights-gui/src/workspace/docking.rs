//! Native, independently persisted dock trees for single and paired captures.
use super::*;
use gpui_kit::component::{
    WindowExt,
    dock::{
        BasePanel, DockArea, DockAreaState, DockEvent, DockLayout, DockPlacement, DockSkin, Panel,
        PanelEvent, PanelId, PanelInfo, PanelState, panel_handle, register_panel,
    },
};
use gpui_kit::{AnyElement, AnyView, EventEmitter, FontWeight, Pixels, Size, relative};
use insights_i18n::{t, tf, tr};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use std::{cell::Cell, rc::Rc};

const VERSION: usize = 2;
const INSPECTOR_WIDTH: f32 = 272.;

fn narrow_layout(width: Pixels, compare: bool) -> bool {
    width < px(if compare { 1280. } else { 1080. })
}
const SINGLE: &[(&str, &str)] = &[
    ("timeline", "Timeline"),
    ("summary", "Summary"),
    ("call-tree", "Call Tree"),
    ("bottom-up", "Bottom-Up"),
    ("inspector", "Inspector"),
];
const DUAL: &[(&str, &str)] = &[
    ("comparison", "Compare"),
    ("regressions", "Regressions"),
    ("comparison-details", "Inspector"),
];
type PanelList = &'static [(&'static str, &'static str)];

struct DockPanel {
    name: &'static str,
    title: &'static str,
    content: AnyView,
    focus: FocusHandle,
    visible: bool,
    active: bool,
    measured: Rc<Cell<Option<Size<Pixels>>>>,
}
impl EventEmitter<PanelEvent> for DockPanel {}
impl Focusable for DockPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl BasePanel for DockPanel {
    fn panel_name(&self) -> &'static str {
        self.name
    }
    fn visible(&self, _: &App) -> bool {
        self.visible
    }
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        cx.notify();
    }
    fn closable(&self, _: &App) -> bool {
        !matches!(self.name, "timeline" | "comparison")
    }
}
impl Panel for DockPanel {
    fn title(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::style::control_progress((self.name, "selection"), self.active, window, cx);
        let theme = cx.theme();
        div()
            .relative()
            .text_size(px(12.))
            .text_color(theme.muted_foreground.blend(theme.foreground.opacity(t)))
            .font_weight(FontWeight::MEDIUM)
            .child(tr(self.title))
            .child(
                div()
                    .debug_selector(|| format!("{}-indicator", self.name))
                    .absolute()
                    .bottom(px(-2.))
                    .left(relative((1. - t) / 2.))
                    .w(relative(t))
                    .h(px(2.))
                    .rounded_full()
                    .bg(theme.table_active_border.opacity(t)),
            )
    }
    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}
impl Render for DockPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let measured = self.measured.clone();
        let content = self.content.entity_id();
        div()
            .track_focus(&self.focus)
            .debug_selector(|| format!("{}-panel", self.name))
            .size_full()
            .overflow_hidden()
            .on_children_prepainted(move |bounds, window, _| {
                let size = bounds.first().map(|b| b.size);
                if measured.replace(size) != size {
                    window.on_next_frame(move |_, cx| cx.notify(content));
                }
            })
            .child(self.content.clone())
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct SavedLayout {
    tree: DockAreaState,
    inspector: bool,
    analysis: bool,
    locked: bool,
}

fn valid_tree(state: &DockAreaState, allowed: PanelList) -> bool {
    fn walk<'a>(
        node: &'a PanelState,
        names: &mut HashSet<&'a str>,
        allowed: PanelList,
        depth: usize,
    ) -> bool {
        if depth > allowed.len() + 1 || node.children.is_empty() {
            return false;
        }
        match &node.info {
            PanelInfo::Stack { sizes, axis } => {
                *axis < 2
                    && sizes.len() == node.children.len()
                    && sizes
                        .iter()
                        .all(|n| (0.0..=65536.).contains(&f32::from(*n)))
                    && node
                        .children
                        .iter()
                        .all(|n| walk(n, names, allowed, depth + 1))
            }
            PanelInfo::Tabs { active_index } => {
                *active_index < node.children.len()
                    && node.children.iter().all(|p| {
                        matches!(p.info, PanelInfo::Panel(_))
                            && p.children.is_empty()
                            && allowed.iter().any(|(name, _)| *name == p.panel_name)
                            && names.insert(&p.panel_name)
                    })
            }
            _ => false,
        }
    }
    let mut names = HashSet::new();
    state.version == Some(VERSION)
        && state.left_dock.is_none()
        && state.right_dock.is_none()
        && state.bottom_dock.is_none()
        && walk(&state.center, &mut names, allowed, 0)
        && names.contains(allowed[0].0)
}

struct ModeLayout {
    area: Entity<DockArea>,
    panels: Vec<Entity<DockPanel>>,
    inspector: bool,
    analysis: bool,
    // In a short comparison, the two timelines take priority. Keep explicit
    // toggles local to the compact layout, leaving the saved split untouched.
    compact_analysis: Option<bool>,
    narrow: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Preset {
    Default,
    Focus,
    Analysis,
    Compare,
}
impl ModeLayout {
    fn new(
        names: PanelList,
        views: Vec<AnyView>,
        saved: Option<SavedLayout>,
        prefs: &UserPreferences,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let (area, skin) = DockSkin::dock_area(names[0].0, Some(VERSION), window, cx);
        skin.set_toggle_button_visible(false, cx);
        skin.set_close_button_visible(true, cx);
        skin.set_split_divider_line_visible(true, cx);
        let panels = names
            .iter()
            .zip(views)
            .map(|(&(name, title), content)| {
                let panel = cx.new(|cx| DockPanel {
                    name,
                    title,
                    content,
                    focus: cx.focus_handle(),
                    visible: true,
                    active: false,
                    measured: Default::default(),
                });
                let weak = panel.downgrade();
                register_panel(cx, name, move |_, _, _| {
                    panel_handle(
                        weak.upgrade()
                            .expect("layout owns its panels during restore"),
                    )
                });
                panel
            })
            .collect();
        let mut result = Self {
            area,
            panels,
            inspector: true,
            analysis: true,
            compact_analysis: None,
            narrow: false,
        };
        if let Some(saved) = saved.filter(|s| valid_tree(&s.tree, names))
            && result
                .area
                .update(cx, |area, cx| area.load(saved.tree, window, cx))
                .is_ok()
        {
            result.inspector = saved.inspector;
            result.analysis = saved.analysis;
            result
                .area
                .update(cx, |area, cx| area.set_locked(saved.locked, window, cx));
        } else {
            result.reset(Preset::Default, window, cx);
            result.inspector = prefs.default_inspector_open;
            result.analysis = prefs.default_bottom_open;
        }
        result.narrow = narrow_layout(window.viewport_size().width, names == DUAL);
        result.apply_visibility(cx);
        result
    }
    fn reset(&mut self, preset: Preset, window: &mut Window, cx: &mut App) {
        self.inspector = preset != Preset::Focus;
        self.set_analysis(preset != Preset::Focus);
        let tabs = |panels: &[Entity<DockPanel>]| {
            panels.iter().fold(DockLayout::tabs(), |tabs, p| {
                tabs.panel_view(panel_handle(p.clone()), cx)
            })
        };
        let last = self.panels.len() - 1;
        let analysis_height = if preset == Preset::Analysis {
            326.
        } else if f32::from(window.viewport_size().height) < 620. {
            152.
        } else {
            224.
        };
        // An offscreen area has never measured its unconstrained children. Seed both
        // slots so persisting the other mode cannot turn a timeline into a 100px pane.
        let size = window.viewport_size();
        let height = (f32::from(size.height) - 58.).max(240.);
        let analysis_height = f32::min(analysis_height, height * 0.49);
        let width = (f32::from(size.width) - f32::from(crate::style::RAIL_WIDTH) - INSPECTOR_WIDTH)
            .max(200.);
        let center = DockLayout::v_split()
            .child(tabs(&self.panels[..1]), Some(px(height - analysis_height)))
            .child(tabs(&self.panels[1..last]), Some(px(analysis_height)));
        let tree = DockLayout::h_split()
            .child(center, Some(px(width)))
            .child(tabs(&self.panels[last..]), Some(px(INSPECTOR_WIDTH)));
        self.area.update(cx, |area, cx| {
            area.set_zoomed_out(window, cx);
            area.set_locked(false, window, cx);
            area.set_center(tree, window, cx);
        });
        self.apply_visibility(cx);
    }
    fn present(&self, index: usize, cx: &App) -> bool {
        self.area
            .read(cx)
            .panel(PanelId::from(self.panels[index].entity_id()))
            .is_some()
    }
    fn inspector_visible(&self, cx: &App) -> bool {
        self.inspector && !self.narrow && self.present(self.panels.len() - 1, cx)
    }
    fn analysis_visible(&self, cx: &App) -> bool {
        self.analysis_open() && (1..self.panels.len() - 1).any(|i| self.present(i, cx))
    }
    fn analysis_open(&self) -> bool {
        self.compact_analysis.unwrap_or(self.analysis)
    }
    fn set_analysis(&mut self, visible: bool) {
        if let Some(compact) = &mut self.compact_analysis {
            *compact = visible;
        } else {
            self.analysis = visible;
        }
    }
    fn apply_visibility(&self, cx: &mut App) {
        for (i, panel) in self.panels.iter().enumerate().skip(1) {
            let visible = if i == self.panels.len() - 1 {
                self.inspector && !self.narrow
            } else {
                self.analysis_open()
            };
            if panel.read(cx).visible != visible {
                panel.update(cx, |p, cx| {
                    p.visible = visible;
                    cx.notify()
                });
            }
        }
        self.area.update(cx, |_, cx| cx.notify());
    }
    fn show(&mut self, i: usize, window: &mut Window, cx: &mut App) {
        if i == self.panels.len() - 1 {
            self.inspector = true
        } else if i > 0 {
            self.set_analysis(true)
        }
        self.apply_visibility(cx);
        self.area.update(cx, |area, cx| {
            area.set_zoomed_out(window, cx);
            area.add_panel_view(
                panel_handle(self.panels[i].clone()),
                DockPlacement::Center,
                None,
                window,
                cx,
            );
        });
    }
    // When a sibling is hidden (e.g. the inspector in a narrow window), GPUI
    // dumps preferred sizes. After dragging a tab into that split these may
    // mix pre-drag and current sizes. Keep the visible panes' measured ratio.
    fn reconcile_sizes(&self, node: &mut PanelState, cx: &App) -> Option<Size<Pixels>> {
        match &mut node.info {
            PanelInfo::Tabs { active_index } => {
                let panel = |i: usize| {
                    let name = &node.children.get(i)?.panel_name;
                    let p = self
                        .panels
                        .iter()
                        .find(|p| p.read(cx).name == name)?
                        .read(cx);
                    p.visible.then_some(p)
                };
                let visible = || (0..node.children.len()).filter_map(panel);
                let mut size = panel(*active_index)
                    .and_then(|p| p.measured.get())
                    .or_else(|| visible().find_map(|p| p.measured.get()))?;
                // The dock uses a 30px title for one panel and a 2rem strip for tabs.
                size.height += if visible().count() > 1 {
                    cx.theme().font_size * 2.
                } else {
                    px(30.)
                };
                Some(size)
            }
            PanelInfo::Stack { sizes, axis } => {
                let mut extent = Size::<Pixels>::default();
                let mut visible = vec![];
                let mut hidden = false;
                for (i, child) in node.children.iter_mut().enumerate() {
                    let Some(size) = self.reconcile_sizes(child, cx) else {
                        hidden = true;
                        continue;
                    };
                    if *axis == 0 {
                        extent.width += size.width;
                        extent.height = extent.height.max(size.height);
                        visible.push((i, f32::from(size.width)));
                    } else {
                        extent.height += size.height;
                        extent.width = extent.width.max(size.width);
                        visible.push((i, f32::from(size.height)));
                    }
                }
                if hidden && visible.len() > 1 {
                    for (i, n) in visible {
                        sizes[i] = px(n);
                    }
                }
                (extent.width > px(0.)).then_some(extent)
            }
            _ => None,
        }
    }
    fn save(&self, cx: &App) -> SavedLayout {
        let area = self.area.read(cx);
        let mut tree = area.dump(cx);
        if !area.is_zoomed() {
            self.reconcile_sizes(&mut tree.center, cx);
        }
        SavedLayout {
            tree,
            inspector: self.inspector,
            analysis: self.analysis,
            locked: area.is_locked(),
        }
    }
}

pub(super) struct Layouts {
    modes: [ModeLayout; 2],
    edit: u64,
    inspector_sheet: Option<AppPage>,
}
fn layout_path() -> PathBuf {
    crate::theme::preference_path().with_file_name("layouts.json")
}

impl Workspace {
    pub(crate) fn panel_width(&self, name: &str, window: &Window, cx: &App) -> f32 {
        self.layouts
            .as_ref()
            .and_then(|layouts| {
                layouts
                    .modes
                    .iter()
                    .flat_map(|mode| &mode.panels)
                    .find(|p| p.read(cx).name == name)
            })
            .and_then(|p| p.read(cx).measured.get())
            .map_or_else(
                || f32::from(window.viewport_size().width),
                |s| f32::from(s.width),
            )
    }
    pub(super) fn init_layouts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = (!cfg!(test))
            .then(|| std::fs::read(layout_path()).ok())
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<[SavedLayout; 2]>(&bytes).ok());
        let modes = [
            ModeLayout::new(
                SINGLE,
                vec![
                    self.panels.stack.clone().into(),
                    self.panels.summary.clone().into(),
                    self.panels.call_tree.clone().into(),
                    self.panels.bottom_up.clone().into(),
                    self.panels.inspector.clone().into(),
                ],
                saved.as_ref().map(|a| a[0].clone()),
                &self.prefs,
                window,
                cx,
            ),
            ModeLayout::new(
                DUAL,
                vec![
                    self.compare.clone().into(),
                    self.regressions.clone().into(),
                    self.compare_inspector.clone().into(),
                ],
                saved.map(|a| a[1].clone()),
                &self.prefs,
                window,
                cx,
            ),
        ];
        for mode in &modes {
            self._subscriptions
                .push(cx.subscribe(&mode.area, |ws, _, event: &DockEvent, cx| {
                    if matches!(event, DockEvent::LayoutChanged) {
                        ws.schedule_layout_save(cx);
                    }
                }));
        }
        self.layouts = Some(Layouts {
            modes,
            edit: 0,
            inspector_sheet: None,
        });
    }
    pub(super) fn update_panel_defaults(&mut self, old: (bool, bool), cx: &mut Context<Self>) {
        let new = (
            self.prefs.default_inspector_open,
            self.prefs.default_bottom_open,
        );
        if old == new {
            return;
        }
        if let Some(layouts) = &mut self.layouts {
            for layout in &mut layouts.modes {
                if old.0 != new.0 {
                    layout.inspector = new.0
                }
                if old.1 != new.1 {
                    layout.analysis = new.1;
                    layout.set_analysis(new.1);
                }
                layout.apply_visibility(cx);
            }
            self.schedule_layout_save(cx);
        }
    }
    fn schedule_layout_save(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            cx.notify();
            return;
        }
        let Some(layouts) = &mut self.layouts else {
            return;
        };
        layouts.edit += 1;
        let edit = layouts.edit;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |ws, cx| {
                let Some(layouts) = ws.layouts.as_ref().filter(|l| l.edit == edit) else {
                    return;
                };
                let state = layouts.modes.each_ref().map(|mode| mode.save(cx));
                let path = layout_path();
                let save = || -> anyhow::Result<()> {
                    std::fs::create_dir_all(path.parent().unwrap())?;
                    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
                    std::fs::write(&tmp, serde_json::to_vec_pretty(&state)?)?;
                    std::fs::rename(tmp, path)?;
                    Ok(())
                };
                if let Err(err) = save() {
                    ws.status_message =
                        Some(tf!("ui.docking.layout_could_not_be_saved", err = err));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    fn mode_index(&self) -> usize {
        usize::from(self.page == AppPage::Compare)
    }
    fn current_layout(&mut self) -> &mut ModeLayout {
        let i = self.mode_index();
        &mut self.layouts.as_mut().unwrap().modes[i]
    }
    pub(super) fn panel_visibility(&self, cx: &App) -> (bool, bool) {
        let mode = &self.layouts.as_ref().unwrap().modes[self.mode_index()];
        (mode.analysis_visible(cx), mode.inspector_visible(cx))
    }
    /// An Inspector sheet lives above the dock tree. A new page can become
    /// active via a shortcut or a completed load, without resizing the dock.
    pub(super) fn dismiss_stale_inspector(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(layouts) = &mut self.layouts
            && layouts
                .inspector_sheet
                .is_some_and(|page| page != self.page)
        {
            layouts.inspector_sheet = None;
            if window.has_active_sheet(cx) {
                window.close_sheet(cx);
            }
        }
    }
    pub(super) fn dock_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compare = self.page == AppPage::Compare;
        let size = window.viewport_size();
        let narrow = narrow_layout(size.width, compare);
        // Below this height a normal split clips even a three-row CPU/GPU pair.
        let compact = compare && size.height < px(560.);
        let mode = self.current_layout();
        if mode.narrow != narrow || mode.compact_analysis.is_some() != compact {
            if mode.narrow && !narrow && window.has_active_sheet(cx) {
                window.close_sheet(cx)
            }
            mode.narrow = narrow;
            if compact != mode.compact_analysis.is_some() {
                mode.compact_analysis = compact.then_some(false);
            }
            mode.apply_visibility(cx);
        }
        mode.area.clone().into_any_element()
    }
    pub(super) fn set_preset(
        &mut self,
        preset: Preset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if preset == Preset::Compare {
            self.navigate(AppPage::Compare, window, cx);
        } else if preset == Preset::Analysis {
            self.navigate(AppPage::Workspace, window, cx);
        }
        self.current_layout().reset(preset, window, cx);
        self.schedule_layout_save(cx);
    }
    pub(super) fn toggle_layout_lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.current_layout().area.update(cx, |area, cx| {
            area.set_locked(!area.is_locked(), window, cx)
        });
        self.schedule_layout_save(cx);
    }
    pub(super) fn show_panel(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index > 1 || matches!(self.page, AppPage::Home | AppPage::Settings) {
            self.navigate(AppPage::Workspace, window, cx);
        }
        self.current_layout().show(index, window, cx);
        self.schedule_layout_save(cx);
    }
    pub(super) fn toggle_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = self.current_layout();
        let last = layout.panels.len() - 1;
        if layout.narrow {
            if window.has_active_sheet(cx) {
                window.close_sheet(cx)
            } else {
                let content = layout.panels[last].read(cx).content.clone();
                self.layouts.as_mut().unwrap().inspector_sheet = Some(self.page);
                window.open_sheet(cx, move |sheet, _, _| {
                    sheet
                        .title(t!("ui.docking.inspector"))
                        .size(px(320.))
                        .child(div().size_full().overflow_hidden().child(content.clone()))
                });
            }
        } else {
            if layout.inspector_visible(cx) {
                layout.inspector = false;
                layout.apply_visibility(cx)
            } else {
                layout.show(last, window, cx)
            }
            self.schedule_layout_save(cx);
        }
    }
    pub(super) fn toggle_bottom_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = self.current_layout();
        if (1..layout.panels.len() - 1).any(|i| layout.present(i, cx)) {
            // Toggling a group should keep its selected tab, even after reordering.
            let open = !layout.analysis_visible(cx);
            layout.set_analysis(open);
            layout.apply_visibility(cx);
            if open {
                layout
                    .area
                    .update(cx, |area, cx| area.set_zoomed_out(window, cx));
            }
        } else {
            layout.show(1, window, cx)
        }
        self.schedule_layout_save(cx);
    }
}

#[cfg(test)]
#[path = "docking_tests.rs"]
mod tests;
