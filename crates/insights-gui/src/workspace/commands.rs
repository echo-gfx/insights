//! Keyboard-first access to workspace actions and layouts.
use super::{docking::Preset, *};
use crate::style;
use WorkbenchCommand::*;
use gpui_kit::AnimationExt;
use gpui_kit::component::Sizable;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem};
use insights_i18n::{t, t_en};

fn item(label: &'static str, keyword: &'static str, action: impl gpui_kit::Action) -> CommandItem {
    CommandItem::new()
        .label(label)
        .keywords([keyword])
        .action(Box::new(action))
}

macro_rules! cmd_item {
    ($key:tt, $action:expr) => {
        item(t!($key), t_en!($key), $action)
    };
}

impl Workspace {
    pub(super) fn open_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commands_open = true;
        self.command.update(cx, |cmd, cx| {
            cmd.set_query("", window, cx);
            cmd.focus(window, cx);
        });
        cx.notify();
    }
    pub(super) fn close_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commands_open = false;
        if self.command.focus_handle(cx).contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }
    pub(super) fn run_command(
        &mut self,
        command: WorkbenchCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            CopyDebugContext => self.copy_debug_context(cx),
            OpenLinkedCapture => self.open_associated(window, cx),
            ExternalToolsSettings => self.open_settings(SettingsSection::ExternalTools, window, cx),
            DefaultLayout => self.set_preset(Preset::Default, window, cx),
            FocusLayout => self.set_preset(Preset::Focus, window, cx),
            AnalysisLayout => self.set_preset(Preset::Analysis, window, cx),
            CompareLayout => self.set_preset(Preset::Compare, window, cx),
            LockLayout => self.toggle_layout_lock(window, cx),
            Timeline => self.show_panel(0, window, cx),
            Summary => self.show_panel(1, window, cx),
            CallTree => self.show_panel(2, window, cx),
            BottomUp => self.show_panel(3, window, cx),
            Flows => self.timeline().update(cx, |p, cx| p.toggle_flows(cx)),
            Gaps => self.timeline().update(cx, |p, cx| p.toggle_bubbles(cx)),
            RestoreTracks => self
                .timeline()
                .update(cx, |p, cx| p.restore_hidden_tracks(cx)),
            Slowest => {
                let side = (self.page == AppPage::Compare).then_some(self.pair.active);
                if let Some(frame) = self.slot(side).frame_stats.slowest_frames.first() {
                    self.focus_debug_frame(side, (frame.start_ns, frame.end_ns), cx);
                }
            }
            Link => self.toggle_link(cx),
            AnchorBase => self.set_anchor(0, cx),
            AnchorHead => self.set_anchor(1, cx),
            AutoAlign => self.reset_alignment(cx),
            CompareRange => self.compare_selection(cx),
            #[cfg(feature = "ui-perf")]
            Performance => {
                self.show_performance = !self.show_performance;
                cx.notify();
            }
            #[cfg(feature = "ui-inspector")]
            InspectUi => window.toggle_inspector(cx),
        }
    }
    pub(super) fn render_commands(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ws = cx.weak_entity();
        let cancel = ws.clone();
        let dismiss = ws.clone();
        let analysis = self.analysis_visible();
        let compare = analysis && self.page == AppPage::Compare;
        let command = Command::new(&self.command)
            .searchable(true)
            .highlight_matches(true)
            .placeholder(t!("ui.common.search_commands"))
            .max_h(px(344.))
            .bordered(false)
            .line_height(px(16.))
            .small()
            .group(CommandGroup::new().label(t!("ui.common.workspace")).items([
                cmd_item!("ui.common.open_trace", OpenTrace),
                cmd_item!("ui.sources.add", AddSource),
                cmd_item!("ui.command.open_comparison", OpenComparison),
                cmd_item!("ui.live.home", GoHome),
                cmd_item!("ui.command.go_to_workspace", GoWorkspace),
                cmd_item!("ui.common.compare_captures", GoCompare),
                cmd_item!("ui.command.toggle_sidebar", ToggleSidebar),
                cmd_item!("ui.command.toggle_light_dark_theme", ToggleTheme),
                cmd_item!("ui.command.open_settings", GoSettings),
                cmd_item!(
                    "ui.command.open_external_tools_settings",
                    ExternalToolsSettings
                ),
            ]))
            .when(analysis, |cmd| {
                cmd.group(CommandGroup::new().label(t!("ui.command.layout")).items([
                    cmd_item!("ui.command.toggle_inspector", ToggleInspector),
                    cmd_item!("ui.command.toggle_analysis_panels", ToggleBottomDrawer),
                    cmd_item!("ui.command.reset_layout_to_default", DefaultLayout),
                    cmd_item!("ui.command.focus_layout", FocusLayout),
                    cmd_item!("ui.command.analysis_layout", AnalysisLayout),
                    cmd_item!("ui.command.compare_layout", CompareLayout),
                    cmd_item!("ui.command.lock_unlock_layout", LockLayout),
                    cmd_item!("ui.command.show_timeline", Timeline),
                    if compare {
                        cmd_item!("ui.command.show_regressions", Summary)
                    } else {
                        cmd_item!("ui.command.show_summary", Summary)
                    },
                    cmd_item!("ui.command.show_call_tree", CallTree),
                    cmd_item!("ui.command.show_bottom_up", BottomUp),
                ]))
                .group(
                    CommandGroup::new().label(t!("ui.common.timeline")).items([
                        cmd_item!("ui.command.find_slices", FocusSearch),
                        cmd_item!("ui.common.copy_debug_context", CopyDebugContext),
                        cmd_item!("ui.common.open_associated_capture", OpenLinkedCapture),
                        cmd_item!("ui.command.focus_slowest_frame", Slowest),
                        cmd_item!("ui.command.fit_all", TimelineReset),
                        cmd_item!("ui.command.cycle_flows_direct_all_off", Flows),
                        cmd_item!("ui.command.toggle_gpu_track_gaps", Gaps),
                        cmd_item!("ui.command.restore_hidden_tracks", RestoreTracks),
                    ]),
                )
            })
            .when(compare, |cmd| {
                cmd.group(
                    CommandGroup::new()
                        .label(t!("ui.common.comparison"))
                        .items([
                            cmd_item!("ui.common.swap_base_and_head", SwapComparison),
                            cmd_item!("ui.command.link_unlink_timelines", Link),
                            cmd_item!("ui.command.set_base_anchor", AnchorBase),
                            cmd_item!("ui.command.set_head_anchor", AnchorHead),
                            cmd_item!("ui.command.align_by_representative_marker", AutoAlign),
                            cmd_item!("ui.command.compare_selection_full_captures", CompareRange),
                        ]),
                )
            });
        #[cfg(feature = "ui-perf")]
        let command = command.item(cmd_item!("ui.command.toggle_fps_monitor", Performance));
        #[cfg(feature = "ui-inspector")]
        let command = command.item(cmd_item!(
            "ui.command.toggle_gpui_element_inspector",
            InspectUi
        ));
        let command = command
            .on_confirm(move |_, window, cx| {
                let _ = ws.update(cx, |ws, cx| ws.close_commands(window, cx));
            })
            .on_cancel(move |window, cx| {
                let ws = cancel.clone();
                window.defer(cx, move |window, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.close_commands(window, cx));
                });
            });
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .occlude()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(gpui_kit::black().opacity(0.28))
                    .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
                        let _ = dismiss.update(cx, |ws, cx| ws.close_commands(window, cx));
                    }),
            )
            .child(
                style::floating(div(), theme)
                    .w(px(500.))
                    .h_auto()
                    .self_start()
                    .overflow_hidden()
                    .child(command),
            )
            .with_animation(
                "commands-enter",
                style::enter_animation(theme),
                |overlay, t| overlay.pt(px(50. - 4. * (1. - t))).opacity(t),
            )
    }
}
