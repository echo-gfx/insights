//! Keyboard-first access to workspace actions and layouts.
use super::{docking::Preset, *};
use WorkbenchCommand::*;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem};
use insights_i18n::tr;

fn item(label: &'static str, action: impl gpui_kit::Action) -> CommandItem {
    CommandItem::new()
        .label(tr(label))
        .keywords([label])
        .action(Box::new(action))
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
        let theme = style::ChromeStyle::panel_theme(cx.theme());
        let ws = cx.weak_entity();
        let cancel = ws.clone();
        let dismiss = ws.clone();
        let analysis = self.analysis_visible();
        let compare = analysis && self.page == AppPage::Compare;
        let command = Command::new(&self.command)
            .searchable(true)
            .highlight_matches(true)
            .placeholder(tr("Search commands…"))
            .max_h(px(344.))
            .bordered(false)
            .line_height(px(16.))
            .small()
            .group(CommandGroup::new().label(tr("Workspace")).items([
                item("Open trace…", OpenTrace),
                item("Open comparison…", OpenComparison),
                item("Go to workspace", GoWorkspace),
                item("Compare captures", GoCompare),
                item("Toggle sidebar", ToggleSidebar),
                item("Toggle light / dark theme", ToggleTheme),
                item("Open settings", GoSettings),
                item("Open external tools settings", ExternalToolsSettings),
            ]))
            .when(analysis, |cmd| {
                cmd.group(CommandGroup::new().label(tr("Layout")).items([
                    item("Toggle inspector", ToggleInspector),
                    item("Toggle analysis panels", ToggleBottomDrawer),
                    item("Reset layout to default", DefaultLayout),
                    item("Focus layout", FocusLayout),
                    item("Analysis layout", AnalysisLayout),
                    item("Compare layout", CompareLayout),
                    item("Lock / unlock layout", LockLayout),
                    item("Show timeline", Timeline),
                    item(
                        if compare {
                            "Show regressions"
                        } else {
                            "Show summary"
                        },
                        Summary,
                    ),
                    item("Show call tree", CallTree),
                    item("Show bottom-up", BottomUp),
                ]))
                .group(CommandGroup::new().label(tr("Timeline")).items([
                    item("Find slices", FocusSearch),
                    item("Copy debug context", CopyDebugContext),
                    item("Open associated capture", OpenLinkedCapture),
                    item("Focus slowest frame", Slowest),
                    item("Fit all", TimelineReset),
                    item("Cycle flows · direct, all, off", Flows),
                    item("Toggle GPU track gaps", Gaps),
                    item("Restore hidden tracks", RestoreTracks),
                ]))
            })
            .when(compare, |cmd| {
                cmd.group(CommandGroup::new().label(tr("Comparison")).items([
                    item("Swap Base and Head", SwapComparison),
                    item("Link / unlink timelines", Link),
                    item("Set Base anchor", AnchorBase),
                    item("Set Head anchor", AnchorHead),
                    item("Align by representative marker", AutoAlign),
                    item("Compare selection / full captures", CompareRange),
                ]))
            });
        #[cfg(feature = "ui-perf")]
        let command = command.item(item("Toggle FPS monitor", Performance));
        #[cfg(feature = "ui-inspector")]
        let command = command.item(item("Toggle GPUI element inspector", InspectUi));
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
            .pt(px(50.))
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
                style::floating(div(), &theme)
                    .w(px(500.))
                    .h_auto()
                    .self_start()
                    .overflow_hidden()
                    .child(command),
            )
    }
}
