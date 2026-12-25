//! Native, independently persisted dock trees for single and paired captures.
use super::*;
use gpui_kit::component::{
    WindowExt,
    dock::{
        BasePanel, DockArea, DockAreaState, DockEvent, DockLayout, DockPlacement, DockSkin, Panel,
        PanelEvent, PanelId, PanelInfo, PanelState, panel_handle, register_panel,
    },
};
use gpui_kit::{AnyElement, AnyView, EventEmitter, Pixels, SharedString, Size};
use insights_i18n::{t, tf, tr};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use std::{cell::Cell, rc::Rc};

const VERSION: usize = 2;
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
    fn closable(&self, _: &App) -> bool {
        !matches!(self.name, "timeline" | "comparison")
    }
}
impl Panel for DockPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .text_size(px(12.))
            .text_color(cx.theme().foreground)
            .font_weight(FontWeight::MEDIUM)
            .child(tr(self.title))
    }
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr(self.title).into())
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
        result.narrow =
            f32::from(window.viewport_size().width) < if names == DUAL { 1440. } else { 1080. };
        result.apply_visibility(cx);
        result
    }
    fn reset(&mut self, preset: Preset, window: &mut Window, cx: &mut App) {
        self.inspector = preset != Preset::Focus;
        self.analysis = preset != Preset::Focus;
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
        let width = (f32::from(size.width) - 44. - 272.).max(200.);
        let center = DockLayout::v_split()
            .child(tabs(&self.panels[..1]), Some(px(height - analysis_height)))
            .child(tabs(&self.panels[1..last]), Some(px(analysis_height)));
        let tree = DockLayout::h_split()
            .child(center, Some(px(width)))
            .child(tabs(&self.panels[last..]), Some(px(272.)));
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
        self.analysis && (1..self.panels.len() - 1).any(|i| self.present(i, cx))
    }
    fn apply_visibility(&self, cx: &mut App) {
        for (i, panel) in self.panels.iter().enumerate().skip(1) {
            let visible = if i == self.panels.len() - 1 {
                self.inspector && !self.narrow
            } else {
                self.analysis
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
            self.analysis = true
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
                    p.visible.then(|| p.measured.get()).flatten()
                };
                let mut size =
                    panel(*active_index).or_else(|| (0..node.children.len()).find_map(panel))?;
                size.height += px(30.); // Native dock tab strip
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
                    self.panels.timeline.clone().into(),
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
        self.layouts = Some(Layouts { modes, edit: 0 });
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
                    layout.analysis = new.1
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
    pub(super) fn dock_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let narrow = f32::from(window.viewport_size().width)
            < if self.page == AppPage::Compare {
                1440.
            } else {
                1080.
            };
        let mode = self.current_layout();
        if mode.narrow != narrow {
            if !narrow && window.has_active_sheet(cx) {
                window.close_sheet(cx)
            }
            mode.narrow = narrow;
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
            self.page = AppPage::Compare
        } else if preset == Preset::Analysis {
            self.page = AppPage::Workspace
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
        if index > 1 || self.page == AppPage::Settings {
            self.page = AppPage::Workspace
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
        if layout.analysis_visible(cx) {
            layout.analysis = false;
            layout.apply_visibility(cx)
        } else {
            layout.show(1, window, cx)
        }
        self.schedule_layout_save(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::load_synthetic_demo;
    use gpui_kit::{TestAppContext, VisualTestContext, component::Root, size};
    use insights_ingest::synthetic::{SyntheticConfig, generate};

    fn mount(cx: &mut TestAppContext, compare: bool) -> (Entity<Workspace>, VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(ThemeMode::Dark, cx);
            crate::actions::bind_keys(cx);
        });
        let mut handle = None;
        let window = cx.open_window(size(px(1280.), px(760.)), |window, cx| {
            let primary = load_synthetic_demo(9000, 15).unwrap();
            let comparison = compare.then(|| {
                let mut head = generate(&SyntheticConfig {
                    slice_count: 11000,
                    frame_count: 17,
                    regressed_pass: Some("GBuffer".into()),
                    degradation_percent: 30.,
                    ..Default::default()
                })
                .unwrap();
                for f in &mut head.frames {
                    f.frame_number += 300;
                }
                // Unequal counts, unrelated frame numbers and an early peak in the Head.
                head.frames[3].end_ns += 1000;
                head.frames[4].start_ns += 1000;
                SessionSlot::new(
                    LoadedSession::from_session(head),
                    Some("secret-head.pftrace".into()),
                )
            });
            let workspace = cx.new(|cx| {
                Workspace::new(
                    primary,
                    true,
                    comparison,
                    Some("secret-base.pftrace".into()),
                    Default::default(),
                    window,
                    cx,
                )
            });
            workspace.update(cx, |ws, cx| ws.initialize(window, cx));
            handle = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        cx.run_until_parked();
        (
            handle.unwrap(),
            VisualTestContext::from_window(window.into(), cx),
        )
    }

    #[gpui_kit::test]
    fn title_bar_and_rail_stay_aligned_with_search_and_long_filenames(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (ws, mut cx) = mount(cx, true);
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let name = format!("{}-抓取测试.pftrace", "render-stages".repeat(15));
                ws.base.session_path = Some(Path::new("before").join(&name));
                ws.comparison.as_mut().unwrap().session_path = Some(Path::new("after").join(&name));
                cx.notify();
            });
        });
        for (width, expected) in [
            (720., 224.),
            (880., 272.),
            (1120., 320.),
            (1280., 320.),
            (1440., 360.),
            (1580., 360.),
            (1920., 360.),
        ] {
            cx.simulate_resize(size(px(width), px(600.)));
            cx.run_until_parked();
            for keys in ["ctrl-f s h a d o w", "escape"] {
                cx.simulate_keystrokes(keys);
                cx.run_until_parked();
                cx.update(|window, _| {
                    let bar = window.find("title-bar").bounds();
                    assert_eq!(bar.size.height, px(36.));
                    let center = window.find("search-center").bounds();
                    let available = window.find("toolbar-content").bounds();
                    assert!((center.center().x - available.center().x).abs() <= px(1.));
                    if available.size.width == px(width) {
                        assert_eq!(center.size.width, px(expected));
                        assert!(
                            (window.find("toggle-sidebar").bounds().center().x - px(22.)).abs()
                                <= px(1.)
                        );
                    }
                    assert_eq!(center.size.height, px(28.));
                    assert!(window.find("session-menu").bounds().right() < center.left());
                    assert!(window.find("toggle-bottom-drawer").bounds().left() > center.right());
                    for id in [
                        "rail-timeline",
                        "rail-compare",
                        "rail-settings",
                        "toggle-theme-btn",
                    ] {
                        let bounds = window.find(id).bounds();
                        assert_eq!(bounds.size, size(px(44.), px(40.)));
                        assert_eq!(bounds.center().x, px(22.));
                    }
                });
            }
        }
    }

    #[gpui_kit::test]
    fn title_bar_search_follows_clicks_and_keyboard_focus(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (ws, mut cx) = mount(cx, false);
        cx.simulate_resize(size(px(720.), px(460.)));
        cx.update(|window, cx| window.click("search-shortcut", cx));
        cx.simulate_keystrokes("s h a");
        assert_eq!(ws.read_with(&cx, |ws, _| ws.search_query.clone()), "sha");
        cx.simulate_keystrokes("ctrl-shift-p ctrl-f d o w");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(!ws.commands_open);
            assert_eq!(ws.search_query, "shadow");
        });
        cx.simulate_keystrokes("ctrl-shift-p ctrl-,");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(!ws.commands_open);
            assert_eq!(ws.page, AppPage::Settings);
        });
        cx.update(|window, cx| {
            let center = window.find("commands").bounds();
            assert_eq!(center.size, size(px(224.), px(28.)));
            assert_eq!(
                center.center().x,
                window.find("toolbar-content").bounds().center().x
            );
            window.click("commands", cx);
        });
        cx.simulate_keystrokes("e x t ctrl-f");
        ws.read_with(&cx, |ws, cx| {
            assert!(ws.commands_open);
            assert_eq!(ws.command.read(cx).query(cx).as_ref(), "ext");
        });
    }

    #[gpui_kit::test]
    fn commands_and_settings_leave_slice_search_intact(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (ws, mut cx) = mount(cx, false);
        cx.simulate_keystrokes("ctrl-f s h a d o w");
        cx.executor().advance_clock(Duration::from_millis(80));
        cx.run_until_parked();
        let count = ws.read_with(&cx, |ws, _| ws.search_count());
        assert!(count > 0);
        cx.update(|window, cx| window.click("commands", cx));
        cx.run_until_parked();
        assert!(ws.read_with(&cx, |ws, _| ws.commands_open));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        for keys in ["ctrl-,", "ctrl-2"] {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            cx.update(|window, _| {
                assert!(window.try_find("search-center").is_none());
                assert!(window.try_find("toggle-inspector").is_none());
                assert!(window.try_find("toggle-bottom-drawer").is_none());
                assert!(window.find("commands").visible());
            });
            cx.simulate_keystrokes("ctrl-f");
            cx.run_until_parked();
            assert!(ws.read_with(&cx, |ws, _| ws.commands_open));
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            let layout = ws.read_with(&cx, |ws, cx| ws.panel_visibility(cx));
            cx.simulate_keystrokes("ctrl-i ctrl-j f3 escape");
            ws.read_with(&cx, |ws, cx| {
                assert_eq!(ws.panel_visibility(cx), layout);
                assert!(ws.search_cursor.is_none());
                assert_eq!(ws.search_query, "shadow");
                assert_eq!(ws.search_count(), count);
            });
        }
        cx.simulate_keystrokes("ctrl-1 f3");
        cx.run_until_parked();
        assert!(ws.read_with(&cx, |ws, _| ws.selected_slice.is_some()));
    }

    #[gpui_kit::test]
    fn session_menu_can_return_to_the_loaded_pair_without_reloading(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (ws, mut cx) = mount(cx, true);
        let before = ws.read_with(&cx, |ws, _| (ws.pair.anchors, ws.load_generation));
        cx.simulate_keystrokes("ctrl-1");
        cx.update(|window, cx| window.click("session-menu", cx));
        cx.run_until_parked();
        cx.update(|window, _| assert!(window.find("popup-menu").visible()));
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.page, AppPage::Compare);
            assert_eq!((ws.pair.anchors, ws.load_generation), before);
        });
    }

    #[gpui_kit::test]
    fn session_menu_keyboard_navigation_focuses_external_tools(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (ws, mut cx) = mount(cx, false);
        cx.simulate_resize(size(px(720.), px(460.)));
        cx.update(|window, cx| window.click("session-menu", cx));
        cx.run_until_parked();
        // There are no recent files in this fixture. Navigate through the
        // details submenu and back, then choose the following entry.
        cx.simulate_keystrokes("down down down right left down enter");
        cx.run_until_parked();
        assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Settings);
        cx.update(|window, _| {
            assert!(window.try_find("popup-menu").is_none());
            assert_eq!(window.find("settings-rescan-tools").focused(), Some(true));
        });
    }

    #[gpui_kit::test]
    fn language_switch_keeps_recordings_and_english_command_search(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        use insights_i18n::Language;
        let (ws, mut cx) = mount(cx, true);
        cx.simulate_keystrokes("ctrl-,");
        cx.update(|window, cx| window.click(("pref-language", 2usize), cx));
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(&cx, |ws, _| ws.prefs.language),
            Language::SimplifiedChinese
        );
        assert_eq!(t!("ui.common.settings"), "设置");
        cx.simulate_keystrokes("ctrl-2");
        cx.run_until_parked();
        assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Compare);
        cx.simulate_keystrokes("ctrl-shift-p o p e n space s e t t i n g s enter");
        cx.run_until_parked();
        assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Settings);
        cx.update(|window, cx| window.click(("pref-language", 1usize), cx));
        cx.run_until_parked();
        assert_eq!(t!("ui.common.settings"), "Settings");
        assert_eq!(
            ws.read_with(&cx, |ws, _| ws.prefs.language),
            Language::English
        );
    }

    #[gpui_kit::test]
    fn settings_fit_minimum_window_and_apply_preferences(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (ws, mut cx) = mount(cx, false);
        cx.simulate_resize(size(px(720.), px(460.)));
        cx.simulate_keystrokes("ctrl-,");
        cx.run_until_parked();
        let scroll = ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.page, AppPage::Settings);
            ws.settings.read(cx).scroll_handle().clone()
        });
        assert_eq!(scroll.offset().y, px(0.));
        let bounds = scroll.bounds();
        assert!(scroll.bounds_for_item(0).unwrap().bottom() <= bounds.bottom());
        cx.update(|window, cx| {
            for id in ["pref-default-inspector", "pref-default-bottom"] {
                let checkbox = window.find(id);
                assert!(checkbox.visible() && checkbox.bounds().bottom() <= bounds.bottom());
                assert_eq!(checkbox.checked(), Some(true));
            }
            assert_eq!(
                window.find(("pref-fps", 4usize)).bounds().size.height,
                style::CONTROL
            );
            window.click(("pref-fps", 4usize), cx);
            window.click(("pref-unit", 2usize), cx);
            window.click(("pref-wheel", 1usize), cx);
            window.click("pref-default-inspector", cx);
            window.click("pref-default-bottom", cx);
        });
        cx.simulate_keystrokes("ctrl-, tab tab");
        cx.update(|window, cx| {
            assert_eq!(window.find(("pref-theme", 1usize)).focused(), Some(true));
            window.press("space", cx);
        });
        cx.run_until_parked();
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.prefs.target_fps, 144);
            assert_eq!(ws.prefs.time_unit, crate::theme::TimeUnit::Us);
            assert!(!ws.prefs.wheel_zoom);
            assert!(!ws.prefs.default_inspector_open && !ws.prefs.default_bottom_open);
            assert!(ws.prefs.is_light() && !cx.theme().is_dark());
            assert_eq!(cx.theme().radius, px(2.));
            assert_eq!(cx.theme().radius_lg, px(4.));
            assert!(!cx.theme().shadow);
        });
        cx.simulate_keystrokes("ctrl-1 ctrl-,");
        cx.update(|window, _| {
            assert_eq!(window.find("pref-default-inspector").checked(), Some(false));
            assert_eq!(window.find("pref-default-bottom").checked(), Some(false));
        });
    }

    #[gpui_kit::test]
    fn settings_tool_links_scroll_once_and_follow_keyboard_focus(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (ws, mut cx) = mount(cx, true);
        let anchors = ws.read_with(&cx, |ws, _| ws.pair.anchors);
        cx.simulate_resize(size(px(720.), px(460.)));
        cx.simulate_keystrokes("ctrl-shift-p e x t e r n a l enter");
        cx.run_until_parked();
        let scroll = ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.page, AppPage::Settings);
            assert!(!ws.commands_open);
            ws.settings.read(cx).scroll_handle().clone()
        });
        let jump = scroll.offset().y;
        assert!(jump < px(0.));
        assert_eq!(
            scroll.bounds_for_item(1).unwrap().top() + jump,
            scroll.bounds().top()
        );
        cx.update(|window, _| {
            let button = window.find("settings-rescan-tools");
            assert_eq!(button.focused(), Some(true));
            assert!(button.visible());
        });
        cx.update(|window, cx| window.press("space", cx));
        cx.run_until_parked();
        assert!(ws.read_with(&cx, |ws, _| {
            ws.status_message
                .as_deref()
                .is_some_and(|message| message.starts_with("Tool scan complete"))
        }));
        for _ in ToolKind::ALL {
            cx.simulate_keystrokes("tab tab");
        }
        cx.run_until_parked();
        let bottom = scroll.offset().y;
        assert!(bottom < jump);
        cx.update(|window, _| {
            let last = window.find(("tool-reset", ToolKind::ALL.len() - 1));
            assert!(last.visible() && last.bounds().right() <= scroll.bounds().right());
            assert_eq!(last.focused(), Some(true));
        });
        cx.dispatch_action(RescanTools);
        cx.dispatch_action(ToggleTheme);
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, bottom);
        cx.simulate_keystrokes("ctrl-,");
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, px(0.));
        cx.simulate_keystrokes("ctrl-2");
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.page, AppPage::Compare);
            assert_eq!(ws.pair.anchors, anchors);
        });
    }

    #[gpui_kit::test]
    fn open_capture_reveals_unbound_and_ambiguous_files_without_guessing(cx: &mut TestAppContext) {
        use insights_ingest::{
            binding::resolve,
            manifest::{LinkedAsset, ManifestAssetKind},
        };
        let (ws, mut cx) = mount(cx, false);
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let frame = &ws.base.session.frames[0];
                ws.focus_debug_frame(None, (frame.start_ns, frame.end_ns), cx);
                ws.base.linked_assets = Arc::new(vec![LinkedAsset {
                    path: "first.rdc".into(),
                    kind: ManifestAssetKind::RenderDoc,
                    rdc_metadata: Some(Default::default()),
                    label: None,
                    binding: None,
                }]);
                ws.base.resolutions = Arc::new(vec![None]);
            })
        });
        cx.simulate_keystrokes("ctrl-i ctrl-enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, cx| {
            assert!(ws.panel_visibility(cx).1);
            assert!(ws.status_message.as_deref().unwrap().contains("bind it"));
        });
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let ctx = ws.debug_context(None, cx);
                let binding = ctx.manual_binding(&ws.base.session).unwrap();
                let resolution = resolve(&ws.base.session, &binding);
                let mut first = ws.base.linked_assets[0].clone();
                first.binding = Some(binding);
                let mut second = first.clone();
                second.path = "second.rdc".into();
                ws.base.linked_assets = Arc::new(vec![first, second]);
                ws.base.resolutions = Arc::new(vec![Some(resolution.clone()), Some(resolution)]);
            })
        });
        cx.simulate_keystrokes("ctrl-i ctrl-enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, cx| {
            assert!(ws.panel_visibility(cx).1);
            assert!(
                ws.status_message
                    .as_deref()
                    .unwrap()
                    .contains("Several matching captures")
            );
        });
        cx.simulate_keystrokes("ctrl-shift-c");
        let text = cx.read_from_clipboard().unwrap().text().unwrap();
        assert!(text.contains("Frame #") && !text.contains(".rdc"));
    }

    #[gpui_kit::test]
    fn debug_context_tracks_the_selected_side_and_does_not_move_viewports(cx: &mut TestAppContext) {
        use insights_ingest::{
            binding::resolve,
            manifest::{LinkedAsset, ManifestAssetKind},
        };
        let (ws, mut cx) = mount(cx, true);
        let axes = cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                for i in 0..2 {
                    let context = ws.debug_context(Some(i), cx);
                    let mut binding = context.manual_binding(&ws.slot(Some(i)).session).unwrap();
                    binding.event_id = Some(11 + i as u64);
                    let slot = if i == 0 {
                        &mut ws.base
                    } else {
                        ws.comparison.as_mut().unwrap()
                    };
                    slot.resolutions =
                        std::sync::Arc::new(vec![Some(resolve(&slot.session, &binding))]);
                    slot.linked_assets = std::sync::Arc::new(vec![LinkedAsset {
                        path: format!("capture-{i}.rdc").into(),
                        kind: ManifestAssetKind::RenderDoc,
                        rdc_metadata: Some(Default::default()),
                        label: None,
                        binding: Some(binding),
                    }]);
                }
                ws.pair
                    .timelines
                    .each_ref()
                    .map(|t| t.read(cx).viewport.axis())
            })
        });
        for i in 0..2 {
            cx.update(|_, cx| ws.update(cx, |ws, _| ws.pair.active = i));
            cx.simulate_keystrokes("ctrl-shift-c");
            cx.run_until_parked();
            let text = cx.read_from_clipboard().unwrap().text().unwrap();
            assert!(text.contains(&format!("capture-{i}.rdc")), "{text}");
            assert!(text.contains(&format!("EID {}", 11 + i)), "{text}");
            assert!(!text.contains(&format!("capture-{}.rdc", 1 - i)));
            ws.read_with(&cx, |ws, cx| {
                assert_eq!(
                    axes,
                    ws.pair
                        .timelines
                        .each_ref()
                        .map(|t| t.read(cx).viewport.axis())
                )
            });
        }
        cx.simulate_keystrokes("ctrl-1");
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let slice = ws.pair.instances[0].clone().unwrap();
                ws.select_slice_instance(slice, cx);
            })
        });
        cx.run_until_parked();
        cx.dispatch_action(WorkbenchCommand::CopyDebugContext);
        assert!(
            cx.read_from_clipboard()
                .unwrap()
                .text()
                .unwrap()
                .contains("EID 11")
        );
    }

    #[gpui_kit::test]
    fn external_tool_navigation_preserves_the_current_comparison(cx: &mut TestAppContext) {
        let (ws, mut cx) = mount(cx, true);
        cx.run_until_parked();
        let state = |ws: &Workspace| {
            assert!(!ws.pair.rows.is_empty());
            (
                ws.pair.anchors.unwrap(),
                ws.pair.selected.clone(),
                ws.pair
                    .instances
                    .each_ref()
                    .map(|s| s.as_ref().map(|v| v.start_ns)),
            )
        };
        let before = ws.read_with(&cx, |ws, _| state(ws));
        cx.dispatch_action(WorkbenchCommand::ExternalToolsSettings);
        cx.run_until_parked();
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.page, AppPage::Settings);
            assert!(ws.settings.read(cx).scroll_handle().offset().y < px(0.));
        });
        cx.simulate_keystrokes("ctrl-2");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.page, AppPage::Compare);
            assert_eq!(state(ws), before);
        });
    }

    #[gpui_kit::test]
    fn palette_accepts_navigation_letters_and_escape(cx: &mut TestAppContext) {
        let (ws, mut cx) = mount(cx, false);
        cx.simulate_keystrokes("ctrl-shift-p");
        cx.simulate_keystrokes("f o c u s");
        ws.read_with(&cx, |ws, cx| {
            assert!(ws.commands_open);
            assert_eq!(ws.command.read(cx).query(cx).as_ref(), "focus");
        });
        cx.simulate_keystrokes("escape");
        ws.read_with(&cx, |ws, cx| {
            assert!(ws.command.read(cx).query(cx).is_empty())
        });
        cx.simulate_keystrokes("escape");
        assert!(!ws.read_with(&cx, |ws, _| ws.commands_open));
        cx.simulate_keystrokes("ctrl-shift-p");
        cx.simulate_keystrokes("f o c u s space l a y enter");
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.panel_visibility(cx), (false, false))
        });
        cx.dispatch_action(WorkbenchCommand::DefaultLayout);
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.panel_visibility(cx), (true, true))
        });
        cx.simulate_keystrokes("ctrl-f");
        cx.simulate_keystrokes("s h a d o w");
        cx.executor().advance_clock(Duration::from_millis(80));
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.search_query, "shadow");
            assert!(ws.search_count() > 0);
        });
        cx.simulate_keystrokes("enter");
        ws.read_with(&cx, |ws, _| assert!(ws.selected_slice.is_some()));
    }

    #[gpui_kit::test]
    fn dock_state_roundtrip_keeps_panels_and_excludes_capture_state(cx: &mut TestAppContext) {
        let (ws, mut cx) = mount(cx, true);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let modes = &ws.layouts.as_ref().unwrap().modes;
                for (i, mode) in modes.iter().enumerate() {
                    let names = if i == 0 { SINGLE } else { DUAL };
                    let saved = mode.save(cx);
                    let data = serde_json::to_string(&saved).unwrap();
                    assert!(!data.contains("secret-"));
                    let roundtrip: SavedLayout = serde_json::from_str(&data).unwrap();
                    assert!(valid_tree(&roundtrip.tree, names));
                    assert!(!valid_tree(
                        &roundtrip.tree,
                        if i == 0 { DUAL } else { SINGLE }
                    ));
                    let mut invalid = roundtrip.tree.clone();
                    invalid.version = Some(VERSION + 1);
                    assert!(!valid_tree(&invalid, names));
                    let PanelInfo::Stack { sizes, .. } = &roundtrip.tree.center.info else {
                        panic!()
                    };
                    assert!(
                        sizes[0] > sizes[1],
                        "offscreen timeline must keep its space"
                    );
                    mode.area
                        .update(cx, |area, cx| area.load(roundtrip.tree, window, cx))
                        .unwrap();
                    assert!((0..names.len()).all(|id| mode.present(id, cx)));
                }
            })
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn linked_views_swap_references_and_keep_workspace_selection_separate(cx: &mut TestAppContext) {
        let (ws, mut cx) = mount(cx, true);
        let anchors = ws.read_with(&cx, |ws, _| {
            assert!(ws.pair.linked);
            assert_eq!(
                ws.pair.selected.as_ref().unwrap().path.last().unwrap(),
                "GBuffer"
            );
            ws.pair.anchors.unwrap()
        });
        cx.simulate_keystrokes("w d");
        cx.run_until_parked();
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let [a, b] = ws.pair.timelines.each_ref().map(|p| p.read(cx).viewport);
                assert_eq!(a.visible_duration(), b.visible_duration());
                assert_eq!(
                    a.axis().0 - anchors[0] as i128,
                    b.axis().0 - anchors[1] as i128
                );
                ws.set_anchor(0, cx);
                ws.set_anchor(1, cx);
                assert!(ws.pair.locked);
                ws.swap_comparison(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                assert_eq!(ws.pair.anchors, Some([anchors[1], anchors[0]]));
                assert_eq!(ws.base.label(), "secret-head.pftrace");
                assert!(ws.selection.is_none());
                ws.align_slowest_frame(cx);
                assert!(ws.pair.linked);
                let base = &ws.base.session.frames;
                let head = &ws.comparison.as_ref().unwrap().session.frames;
                assert_eq!(
                    ws.pair.anchors,
                    Some([base[3].start_ns, head.last().unwrap().start_ns])
                );
                assert_eq!(base[3].frame_number, 303);
            })
        });
    }

    #[gpui_kit::test]
    fn search_queues_enter_and_wraps_across_captures(cx: &mut TestAppContext) {
        let (ws, mut cx) = mount(cx, true);
        cx.simulate_keystrokes("ctrl-f");
        cx.simulate_keystrokes("g b u f f e r enter");
        cx.executor().advance_clock(Duration::from_millis(80));
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.search_matches.iter().all(|hits| !hits.is_empty()));
            assert_eq!(ws.search_cursor, Some(0));
            assert_eq!(ws.pair.active, 0);
        });
        cx.simulate_keystrokes("shift-f3");
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.page, AppPage::Compare);
            assert_eq!(ws.search_cursor, Some(ws.search_count() - 1));
            assert_eq!(ws.pair.active, 1);
            assert_eq!(ws.pair.instances[1].as_ref().unwrap().name, "GBuffer");
        });
        cx.simulate_keystrokes("f3");
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.pair.active, 0);
            assert!(ws.selected_slice.is_none());
        });
    }

    #[gpui_kit::test]
    fn scoped_samples_keep_the_reference_and_auto_restores_full_capture_alignment(
        cx: &mut TestAppContext,
    ) {
        let (ws, mut cx) = mount(cx, true);
        let (anchors, axes) = cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                ws.set_anchor(0, cx);
                ws.set_anchor(1, cx);
                let anchors = ws.pair.anchors.unwrap();
                let axes = ws
                    .pair
                    .timelines
                    .each_ref()
                    .map(|p| p.read(cx).viewport.axis());
                let period = ws.base.session.frames[0].duration_ns();
                let offset = if anchors.iter().all(|&start| start > period) {
                    -(period as i64)
                } else {
                    period as i64
                };
                let t = anchors[0].saturating_add_signed(offset);
                ws.pair.timelines[0].update(cx, |p, _| {
                    p.viewport.set_measure_range(Some((t, t + 500_000)))
                });
                ws.compare_selection(cx);
                assert!(ws.pair.loading);
                assert!(ws.pair.instances.iter().all(Option::is_none));
                (anchors, axes)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                assert_eq!(ws.pair.anchors, Some(anchors));
                assert_eq!(
                    ws.pair
                        .timelines
                        .each_ref()
                        .map(|p| p.read(cx).viewport.axis()),
                    axes
                );
                let ranges = ws.pair.scope.unwrap();
                for (i, (lo, hi)) in ranges.into_iter().enumerate() {
                    let slice = ws.pair.instances[i].as_ref().unwrap();
                    assert!(slice.start_ns < hi && slice.end_ns() > lo);
                    assert_ne!(slice.start_ns, anchors[i]);
                }
                assert!(!ws.pair.rows.is_empty());
                ws.reset_alignment(cx);
            })
        });
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.pair.scope.is_none());
            assert!(!ws.pair.rows.is_empty());
            assert!(!ws.pair.locked && ws.pair.linked);
            assert_eq!(ws.pair.anchors, Some(anchors));
        });
    }

    #[gpui_kit::test]
    fn stale_focus_and_load_results_do_not_override_the_latest_request(cx: &mut TestAppContext) {
        let (ws, mut cx) = mount(cx, true);
        let anchors = cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                ws.set_anchor(0, cx);
                ws.set_anchor(1, cx);
                for pass in ["ShadowPass", "PostProcess"] {
                    ws.focus_pair(
                        MarkerKey {
                            domain: TrackDomain::Gpu,
                            path: vec!["Frame".into(), pass.into()],
                        },
                        cx,
                    );
                }
                ws.pair.anchors
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                assert!(ws.pair.locked);
                assert_eq!(ws.pair.anchors, anchors);
                for slice in ws.pair.instances.iter().flatten() {
                    assert_eq!(slice.name, "PostProcess");
                }
                assert!(ws.pair.instances.iter().all(Option::is_some));
                ws.load_demo(1000, 5, cx);
                ws.load_demo(2000, 12, cx);
            })
        });
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.base.session.frames.len(), 12);
            assert!(ws.pending_loads.iter().all(Option::is_none));
            assert!(!ws.pair.loading && !ws.pair.locating);
        });
    }

    #[gpui_kit::test]
    #[cfg(debug_assertions)]
    fn clicking_a_summary_row_focuses_its_instance_and_copies_the_row(cx: &mut TestAppContext) {
        let (ws, mut cx) = mount(cx, false);
        let target = cx.debug_bounds("marker-row-1").unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
        let name = ws.read_with(&cx, |ws, _| {
            let selected = ws.selected_slice.as_ref().unwrap();
            assert_eq!(ws.selection, Some(selected.key()));
            selected.name.clone()
        });
        cx.simulate_keystrokes("ctrl-c");
        let text = cx.read_from_clipboard().unwrap().text().unwrap();
        assert!(text.contains(&name) && text.contains('\t'));
    }
}
