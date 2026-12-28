//! Shared hand-off for the single inspector, both sides of Compare and the command palette.
use super::*;
use crate::session::{format_duration, format_file_size};
use crate::style;
use gpui_kit::{
    AnyElement, ClipboardItem, FontWeight, WeakEntity,
    component::{Sizable, WindowExt, button::ButtonVariants, input::Input},
};
use insights_i18n::{t, tf, tr};
use insights_ingest::{
    binding::{Candidate, DebugContext, Resolution, resolve},
    manifest::{LinkedAsset, ManifestAssetKind, save_binding_checked},
};
use insights_tools::{ToolAction, launch};

#[derive(Default)]
pub(super) struct EvidenceState {
    expanded: [bool; 3],
    preview: Option<(PathBuf, Arc<gpui_kit::Image>)>,
    edit: Option<Edit>,
    launch_id: u64,
    preview_id: u64,
}

impl EvidenceState {
    pub(super) fn refresh_language(&self, window: &mut Window, cx: &mut App) {
        if let Some(edit) = &self.edit {
            edit.event.update(cx, |input, cx| {
                input.set_placeholder(t!("ui.evidence.optional_renderdoc_eid"), window, cx)
            });
        }
    }

    pub(super) fn reset(&mut self) {
        *self = Self {
            launch_id: self.launch_id + 1,
            preview_id: self.preview_id + 1,
            ..Default::default()
        };
    }
}

enum ViewerChoiceError {
    NoViewer,
    NeedsBinding,
    Multiple,
}

struct Edit {
    side: Option<usize>,
    path: PathBuf,
    selection: DebugContext,
    event: Entity<InputState>,
}

impl SessionSlot {
    fn asset(&self, index: Option<usize>) -> Option<&LinkedAsset> {
        match index {
            Some(i) => self.linked_assets.get(i),
            None => self.primary.as_ref(),
        }
    }
    fn mapping(&self, index: usize) -> Option<&Resolution> {
        self.resolutions.get(index)?.as_ref()
    }
    fn event(&self, index: Option<usize>, context: &DebugContext) -> Option<u32> {
        let Some(i) = index else {
            let primary = self.primary.as_ref()?;
            if primary.kind != ManifestAssetKind::RenderDoc
                || self.session.source_format != insights_model::SourceFormat::RenderDoc
                || self.session.metadata.ambiguous_stream
            {
                return None;
            }
            return context
                .slice_uint(&self.session, "rdc.event_id")
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&id| id > 0);
        };
        let asset = self.linked_assets.get(i)?;
        if asset.kind != ManifestAssetKind::RenderDoc
            || asset.rdc_metadata.is_none()
            || self.session.metadata.ambiguous_stream
        {
            return None;
        }
        context.event(asset.binding.as_ref()?, self.mapping(i)?)
    }

    fn handoff(&self, context: &DebugContext, index: Option<usize>) -> String {
        let mut parts = vec![self.label()];
        let detail = context.describe(&self.session);
        if !detail.is_empty() {
            parts.push(detail);
        }
        if let Some(asset) = self.asset(index) {
            parts.push(asset.path.display().to_string());
            if let Some(id) = self.event(index, context) {
                parts.push(format!("EID {id}"));
            }
        }
        parts.join(" · ")
    }
}

impl Workspace {
    pub(crate) fn debug_context(&self, side: Option<usize>, cx: &App) -> DebugContext {
        let slot = self.slot(side);
        let (slice, range) = match side {
            None => (self.selected_slice.as_ref(), self.active_time_range),
            Some(i) => (
                self.pair.instances[i].as_ref(),
                self.pair.timelines[i]
                    .read(cx)
                    .viewport
                    .measure_range()
                    .or_else(|| self.pair.scope.map(|v| v[i])),
            ),
        };
        DebugContext::new(
            &slot.session,
            slice.map(|s| (s.track_id, s.depth, s.slice_index)),
            range.map(|(a, b)| (a.min(b), a.max(b))),
        )
    }
    fn refresh_evidence(&self, cx: &mut Context<Self>) {
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        cx.notify();
    }
    pub(crate) fn focus_debug_frame(
        &mut self,
        side: Option<usize>,
        range: (u64, u64),
        cx: &mut Context<Self>,
    ) {
        let timeline = if let Some(i) = side {
            self.pick_pair(i, None, cx);
            self.pair.timelines[i].clone()
        } else {
            self.clear_selection(cx);
            self.set_active_time_range(Some((range.0.into(), range.1.into())), cx);
            self.source_timeline()
        };
        timeline.update(cx, |panel, cx| {
            panel.viewport.set_measure_range(Some(range));
            panel.focus_range(range.0, range.1, cx);
        });
        self.refresh_evidence(cx);
    }
    fn reveal_candidate(&mut self, side: Option<usize>, hit: &Candidate, cx: &mut Context<Self>) {
        let s = &self.slot(side).session;
        if let (Some(track_id), Some(depth), Some(slice_index)) =
            (hit.track_id, hit.depth, hit.index)
        {
            if let Some(i) = side {
                if let Some(slice) = SelectedSlice::from_hit(
                    s,
                    Instance {
                        start_ns: hit.start_ns,
                        track_id,
                        depth,
                        slice_index,
                    },
                ) {
                    self.pair.timelines[i].update(cx, |p, cx| {
                        p.reveal(s, &slice);
                        p.focus_slice(&slice, cx);
                    });
                    self.pick_pair(i, Some(slice), cx);
                }
            } else {
                self.focus_slice(track_id, depth, slice_index, cx);
            }
        } else if let Some(f) = s
            .frames
            .iter()
            .find(|f| Some(f.frame_number) == hit.frame_id && f.start_ns == hit.start_ns)
        {
            self.focus_debug_frame(side, (f.start_ns, f.end_ns), cx)
        }
    }

    // Ok(None) means the primary file itself has a native viewer.
    fn unique_link(
        &self,
        side: Option<usize>,
        ctx: &DebugContext,
    ) -> Result<Option<usize>, ViewerChoiceError> {
        let slot = self.slot(side);
        let mut first = None;
        let mut has_viewer = false;
        for (i, asset) in slot.linked_assets.iter().enumerate() {
            if ToolKind::viewer(&asset.path).is_none() {
                continue;
            }
            has_viewer = true;
            if slot.mapping(i).is_some_and(|r| ctx.relevant(r)) && first.replace(i).is_some() {
                return Err(ViewerChoiceError::Multiple);
            }
        }
        if first.is_some()
            || slot
                .primary
                .as_ref()
                .is_some_and(|a| ToolKind::viewer(&a.path).is_some())
        {
            Ok(first)
        } else if has_viewer {
            Err(ViewerChoiceError::NeedsBinding)
        } else {
            Err(ViewerChoiceError::NoViewer)
        }
    }

    pub(super) fn open_associated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.analysis_visible() {
            return;
        }
        let side = (self.page == AppPage::Compare).then_some(self.pair.active);
        let ctx = self.debug_context(side, cx);
        let message = match self.unique_link(side, &ctx) {
            Ok(index) => {
                self.open_evidence(side, index, true, cx);
                return;
            }
            Err(ViewerChoiceError::NoViewer) => {
                self.status_message =
                    Some(t!("ui.evidence.open_a_capture_folder_to_link_files").into());
                cx.notify();
                return;
            }
            Err(ViewerChoiceError::NeedsBinding) => {
                self.evidence.expanded[side.unwrap_or(2)] = true;
                t!("ui.evidence.choose_a_capture_in_the_inspector_or")
            }
            Err(ViewerChoiceError::Multiple) => {
                t!("ui.evidence.several_matching_captures_choose_one")
            }
        };
        self.status_message = Some(message.into());
        if !self.panel_visibility(cx).1 && !window.has_active_sheet(cx) {
            self.toggle_inspector(window, cx);
        }
        self.refresh_evidence(cx);
    }

    pub(super) fn copy_debug_context(&mut self, cx: &mut Context<Self>) {
        if !self.analysis_visible() {
            return;
        }
        let side = (self.page == AppPage::Compare).then_some(self.pair.active);
        self.copy_context(side, cx);
    }
    fn handoff(&self, side: Option<usize>, context: &DebugContext, index: Option<usize>) -> String {
        let mut text = self.slot(side).handoff(context, index);
        if side.is_some() || !self.has_sources() {
            return text;
        }
        use super::sources::Alignment;
        use std::fmt::Write;
        let source = self.active_source();
        let alignment = match source.alignment {
            Alignment::Primary => "primary".to_owned(),
            Alignment::Relative => "start-aligned, uncalibrated".to_owned(),
            Alignment::Calibrated(error) => format!("clock ±{error} ns"),
            Alignment::Manual => "manual".to_owned(),
        };
        let offset = source.start_offset();
        let _ = write!(
            text,
            "\nShared axis · {} · {alignment} · offset {offset:+} ns",
            self.primary_slot().label()
        );
        if let Some(slice) = &self.selected_slice {
            let start = source.mapping.to_axis(slice.start_ns.into());
            if slice.sample {
                let _ = write!(text, " · sample at {start} ns");
            } else {
                let end = source.mapping.to_axis(slice.end_ns().into());
                let _ = write!(text, " · [{start}, {end}) ns");
            }
        }
        if let Some((lo, hi)) = self.sources.scope {
            let _ = write!(text, "\nSelection · [{lo}, {hi}) ns (axis)");
            if let Some((owner, number)) = self.scope_frame()
                && let Some(slot) = self.timeline_slot(TimelineTarget::Source(owner))
            {
                let _ = write!(text, " · {} · Frame #{number}", slot.label());
            }
            if let Some(event) = self.selected_boundary_event() {
                use insights_query::window::BoundaryEvent;
                text.push_str(match event {
                    BoundaryEvent::MayLeave => {
                        "\nClock uncertainty · selected event may fall outside the selection"
                    }
                    BoundaryEvent::MayEnter => {
                        "\nClock uncertainty · selected event may overlap the selection"
                    }
                });
            }
        }
        text
    }

    fn copy_context(&mut self, side: Option<usize>, cx: &mut Context<Self>) {
        let ctx = self.debug_context(side, cx);
        let index = self.unique_link(side, &ctx).ok().flatten();
        let text = self.handoff(side, &ctx, index);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status_message = Some(t!("ui.evidence.debug_context_copied").into());
        cx.notify();
    }

    fn open_evidence(
        &mut self,
        side: Option<usize>,
        index: Option<usize>,
        locate: bool,
        cx: &mut Context<Self>,
    ) {
        let slot = self.slot(side);
        let Some(asset) = slot.asset(index) else {
            return;
        };
        let context = self.debug_context(side, cx);
        let event = slot.event(index, &context).filter(|_| locate);
        let action = ToolAction::for_path(&asset.path, &self.bridge_tools, event);
        let kind = match action {
            ToolAction::Locate(_) => ToolKind::RenderDoc,
            ToolAction::Open(kind) => kind,
            other => {
                self.status_message = Some(action_label(other));
                cx.notify();
                return;
            }
        };
        let Some(tool) = self.bridge_tools.iter().find(|t| t.kind == kind) else {
            return;
        };
        let result = launch(tool, &asset.path, event);
        if result.is_ok() && event.is_none() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.handoff(side, &context, index),
            ));
        }
        self.evidence.launch_id += 1;
        let ticket = self.evidence.launch_id;
        match result {
            Err(e) => {
                self.status_message = Some(tf!(
                    "ui.evidence.could_not_start",
                    v = kind.display_name(),
                    e = tr(&e.to_string())
                ))
            }
            Ok(mut child) if event.is_some() => {
                self.status_message = Some(tf!(
                    "ui.evidence.renderdoc_started_verifying_eid",
                    v = event.unwrap()
                ));
                let task = cx
                    .background_executor()
                    .spawn(async move { child.confirmation() });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |ws, cx| {
                        if ws.evidence.launch_id != ticket {
                            return;
                        }
                        ws.status_message = Some(match result {
                            Ok(Some(id)) => tf!("ui.evidence.renderdoc_selected_eid", id = id),
                            Ok(None) => t!("ui.evidence.renderdoc_started_selection").into(),
                            Err(e) => tf!(
                                "ui.evidence.use_open_copy_for_manual_navigation",
                                e = tr(&e.to_string())
                            ),
                        });
                        cx.notify();
                    });
                })
                .detach();
            }
            Ok(_) => {
                self.status_message = Some(tf!(
                    "ui.evidence.started_context_copied",
                    v = kind.display_name()
                ))
            }
        }
        cx.notify();
    }

    fn edit_link(
        &mut self,
        side: Option<usize>,
        i: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = self.debug_context(side, cx);
        let slot = self.slot(side);
        let Some(asset) = slot.linked_assets.get(i) else {
            return;
        };
        let event = slot.event(Some(i), &context);
        let input = cx.new(|cx| {
            let mut field =
                InputState::new(window, cx).placeholder(t!("ui.evidence.optional_renderdoc_eid"));
            if let Some(id) = event {
                field.set_value(id.to_string(), window, cx);
            }
            field
        });
        self.evidence.edit = Some(Edit {
            side,
            path: asset.path.clone(),
            selection: context,
            event: input,
        });
        self.status_message = None;
        self.refresh_evidence(cx);
    }
    fn save_link(
        &mut self,
        side: Option<usize>,
        i: usize,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        use anyhow::{Context as _, ensure};
        let edit = self
            .evidence
            .edit
            .as_ref()
            .context(t!("ui.evidence.choose_a_capture_first"))?;
        let slot = self.slot(side);
        let file = slot
            .manifest
            .as_ref()
            .context(t!("ui.evidence.save_the_manifest_first"))?;
        let asset = slot
            .linked_assets
            .get(i)
            .context(t!("ui.evidence.capture_changed"))?;
        ensure!(
            edit.side == side
                && edit.path == asset.path
                && edit.selection == self.debug_context(side, cx),
            t!("ui.evidence.selection_changed_choose_the_target")
        );
        let mut binding = edit
            .selection
            .manual_binding(&slot.session)
            .context(t!("ui.evidence.select_a_unique_frame_or_pass"))?;
        let text = edit.event.read(cx).value();
        if !text.trim().is_empty() {
            let n = text
                .trim()
                .parse::<u32>()
                .context(t!("ui.evidence.expected_a_positive_renderdoc_event"))?;
            ensure!(n > 0, t!("ui.evidence.expected_a_positive_renderdoc_event"));
            binding.event_id = Some(n as u64);
        }
        let primary = slot
            .primary
            .as_ref()
            .context(t!("ui.evidence.capture_changed"))?;
        let binding = save_binding_checked(
            file,
            &asset.path,
            &slot.session,
            &binding,
            Some((primary, asset)),
        )?;
        let session = slot.session.clone();
        let resolution = resolve(&session, &binding);
        // Swapping Base and Head can leave a second view of this same recording.
        for view in self
            .all_slots_mut()
            .filter(|view| Arc::ptr_eq(&session, &view.session))
        {
            Arc::make_mut(&mut view.resolutions)[i] = Some(resolution.clone());
            Arc::make_mut(&mut view.linked_assets)[i].binding = Some(binding.clone());
        }
        self.evidence.edit = None;
        Ok(())
    }

    fn preview_capture(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.evidence.preview_id = self.evidence.preview_id.wrapping_add(1);
        let ticket = self.evidence.preview_id;
        if self
            .evidence
            .preview
            .as_ref()
            .is_some_and(|(p, _)| *p == path)
        {
            self.evidence.preview = None;
            self.refresh_evidence(cx);
            return;
        }
        let task = cx
            .background_executor()
            .spawn(async move { insights_ingest::rdc::thumbnail(&path).map(|v| (path, v)) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.evidence.preview_id != ticket {
                    return;
                }
                if let Ok((path, Some(jpeg))) = result {
                    ws.evidence.preview = Some((
                        path,
                        Arc::new(gpui_kit::Image::from_bytes(
                            gpui_kit::ImageFormat::Jpeg,
                            jpeg,
                        )),
                    ));
                } else {
                    ws.status_message = Some(t!("ui.evidence.capture_preview_unavailable").into());
                }
                ws.refresh_evidence(cx);
            });
        })
        .detach();
    }

    pub(crate) fn evidence_panel(
        &self,
        workspace: &WeakEntity<Self>,
        side: Option<usize>,
        theme: &Theme,
        cx: &App,
    ) -> AnyElement {
        let slot = self.slot(side);
        let context = self.debug_context(side, cx);
        let key = side.unwrap_or(2);
        let ws = workspace.clone();
        let mut panel = div().flex().flex_col().gap_1().text_xs();
        let mut summary = vec![];
        if let Some(id) = context.location.frame_id {
            summary.push(tf!("ui.evidence.frame_num", id = id));
        }
        if let Some(queue) = &context.location.queue {
            summary.push(queue.clone());
        }
        if let Some(pass) = context.location.pass_id {
            summary.push(tf!("ui.evidence.pass_id", pass = pass));
        }
        if !summary.is_empty() {
            panel = panel.child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(summary.join(" · ")),
            );
        }
        panel = panel.child(
            style::button(("copy-context", key))
                .ghost()
                .label(t!("ui.evidence.copy_context"))
                .on_click(move |_, _, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.copy_context(side, cx));
                }),
        );
        let shortcut = (side.is_none() || side == Some(self.pair.active))
            .then(|| self.unique_link(side, &context).ok())
            .flatten();
        let mut visible = vec![];
        let mut others = vec![];
        for i in 0..slot.linked_assets.len() {
            if context.interval.is_none() || slot.mapping(i).is_some_and(|r| context.relevant(r)) {
                visible.push(Some(i));
            } else {
                others.push(Some(i));
            }
        }
        if let Some(original) = &slot.primary
            && ToolKind::viewer(&original.path).is_some()
        {
            visible.push(None);
        }
        if !others.is_empty() {
            let expanded = self.evidence.expanded[key];
            let toggle = workspace.clone();
            let label = if expanded {
                t!("ui.evidence.hide_other_captures").into()
            } else {
                tf!("ui.evidence.other_captures", v = others.len())
            };
            panel = panel.child(
                style::button(("more-captures", key))
                    .ghost()
                    .label(label)
                    .on_click(move |_, _, cx| {
                        let _ = toggle.update(cx, |ws, cx| {
                            ws.evidence.expanded[key] = !expanded;
                            ws.refresh_evidence(cx);
                        });
                    }),
            );
            if expanded {
                visible.extend(others);
            }
        }
        if slot.session_path.as_ref().is_some_and(|p| {
            p.is_dir()
                && !p
                    .join(insights_ingest::manifest::MANIFEST_FILE_NAME)
                    .exists()
        }) {
            let save = workspace.clone();
            panel = panel.child(
                style::button(("save-folder", key))
                    .secondary()
                    .label(t!("ui.evidence.save_manifest"))
                    .on_click(move |_, _, cx| {
                        let _ = save.update(cx, |ws, cx| ws.save_capture_directory(side, cx));
                    }),
            );
        }
        for index in visible {
            panel = panel.child(self.evidence_row(
                workspace,
                side,
                index,
                &context,
                shortcut == Some(index),
                theme,
            ));
        }
        if side.is_some() {
            return panel.into_any_element();
        }
        let no_captures = slot.linked_assets.is_empty()
            && slot
                .primary
                .as_ref()
                .is_some_and(|p| ToolKind::viewer(&p.path).is_none());
        let title = style::panel_label(theme, t!("ui.inspector.debug_context"))
            .id("debug-context")
            .when(no_captures, |el| {
                el.tooltip(|window, cx| {
                    style::tooltip(
                        t!("ui.evidence.open_a_capture_folder_to_link_files"),
                        cx.theme(),
                    )
                    .max_w(px(280.))
                    .build(window, cx)
                })
            });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(title)
            .child(panel)
            .into_any_element()
    }
    fn evidence_row(
        &self,
        workspace: &WeakEntity<Self>,
        side: Option<usize>,
        index: Option<usize>,
        context: &DebugContext,
        shortcut: bool,
        theme: &Theme,
    ) -> AnyElement {
        let slot = self.slot(side);
        let key = side.unwrap_or(2);
        let asset = slot.asset(index).unwrap();
        let id = format!(
            "capture-{key}-{}",
            index.map_or_else(|| "source".to_owned(), |i| i.to_string())
        );
        let title = asset.path.file_name().unwrap_or_default().to_string_lossy();
        let role = if index.is_none() {
            t!("ui.evidence.original")
        } else {
            asset
                .label
                .as_deref()
                .unwrap_or_else(|| tr(asset.kind.label()))
        };
        let mut row = div()
            .flex()
            .flex_col()
            .gap_1()
            .py_1()
            .border_t_1()
            .border_color(theme.table_row_border)
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{role} · {title}")),
            );
        let event = slot.event(index, context);
        let action = ToolAction::for_path(&asset.path, &self.bridge_tools, event);
        let mut buttons = div().flex().flex_wrap().gap_1();
        if side.is_none()
            && index.is_some()
            && asset.path.is_file()
            && !matches!(
                asset.kind,
                ManifestAssetKind::Attachment | ManifestAssetKind::RenderDoc
            )
            && !self
                .workspace_slots()
                .any(|s| s.primary.as_ref().is_some_and(|a| a.path == asset.path))
        {
            let add = workspace.clone();
            let linked = asset.clone();
            buttons = buttons.child(
                style::button(format!("{id}-add"))
                    .secondary()
                    .label(t!("ui.sources.overlay"))
                    .on_click(move |_, _, cx| {
                        let _ = add.update(cx, |ws, cx| ws.add_linked_asset(linked.clone(), cx));
                    }),
            );
        }
        match action {
            ToolAction::Open(_) | ToolAction::Locate(_) => {
                if let Some(eid) = event {
                    let open = workspace.clone();
                    buttons = buttons.child(
                        style::button(format!("{id}-locate"))
                            .primary()
                            .label(tf!("ui.evidence.renderdoc_eid", v = eid))
                            .tooltip(tr(if shortcut {
                                "Verify this event in RenderDoc (Ctrl+Enter)"
                            } else {
                                "Open this trusted RDC and verify the event in RenderDoc"
                            }))
                            .on_click(move |_, _, cx| {
                                let _ = open
                                    .update(cx, |ws, cx| ws.open_evidence(side, index, true, cx));
                            }),
                    );
                }
                let launch = workspace.clone();
                buttons = buttons.child(
                    style::button(format!("{id}-open"))
                        .map(|button| match action {
                            ToolAction::Open(kind) => button
                                .primary()
                                .label(tf!("ui.evidence.open_in", v = kind.display_name())),
                            _ => button.secondary().label(t!("ui.evidence.open_copy")),
                        })
                        .tooltip(tr(if shortcut && event.is_none() {
                            "Open the matched file and copy context (Ctrl+Enter)"
                        } else {
                            "Open the original capture and copy the selected debug context"
                        }))
                        .on_click(move |_, _, cx| {
                            let _ = launch
                                .update(cx, |ws, cx| ws.open_evidence(side, index, false, cx));
                        }),
                );
            }
            ToolAction::InEcho if side.is_none() && self.comparison.is_none() => {
                let open = workspace.clone();
                let path = asset.path.clone();
                buttons = buttons.child(
                    style::button(format!("{id}-compare"))
                        .secondary()
                        .label(t!("ui.evidence.compare_in_echo"))
                        .on_click(move |_, _, cx| {
                            let _ = open.update(cx, |ws, cx| ws.load_path(path.clone(), true, cx));
                        }),
                );
            }
            _ => {
                row = row.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(action_label(action)),
                );
                if let ToolAction::MissingTool(kind) = action {
                    let settings = workspace.clone();
                    buttons = buttons.child(
                        style::button(format!("{id}-settings"))
                            .ghost()
                            .label(t!("ui.evidence.configure_viewer"))
                            .on_click(move |_, window, cx| {
                                let _ = settings.update(cx, |ws, cx| {
                                    ws.open_settings(SettingsSection::Tool(kind), window, cx)
                                });
                            }),
                    );
                }
            }
        }
        if index.is_none()
            && asset.kind == ManifestAssetKind::Jfr
            && slot.session.tracks.is_empty()
            && slot.session.counters.is_empty()
        {
            let settings = workspace.clone();
            let retry = workspace.clone();
            buttons = buttons
                .child(
                    style::button(format!("{id}-configure-jfr"))
                        .ghost()
                        .label(t!("ui.sources.configure_jfr"))
                        .on_click(move |_, window, cx| {
                            let _ = settings.update(cx, |ws, cx| {
                                ws.open_settings(SettingsSection::Tool(ToolKind::Jfr), window, cx)
                            });
                        }),
                )
                .child(
                    style::button(format!("{id}-retry-jfr"))
                        .secondary()
                        .label(t!("ui.sources.retry_jfr"))
                        .on_click(move |_, _, cx| {
                            let _ = retry.update(cx, |ws, cx| ws.reload_without_cache(side, cx));
                        }),
                );
        }
        if let Some(meta) = &asset.rdc_metadata {
            let version = meta.renderdoc_version.as_deref().unwrap_or("RDC");
            row = row.child(div().text_color(theme.muted_foreground).child(format!(
                "{version} · {}",
                format_file_size(meta.file_size_bytes)
            )));
            if index.is_none() && asset.kind == ManifestAssetKind::RenderDoc {
                let replay = workspace.clone();
                buttons = buttons.child(
                    style::button(format!("{id}-re-replay"))
                        .ghost()
                        .label(t!("ui.evidence.re_replay"))
                        .on_click(move |_, _, cx| {
                            let _ = replay.update(cx, |ws, cx| ws.reload_without_cache(side, cx));
                        }),
                );
            }
            if meta.thumbnail_size.is_some() {
                let preview = workspace.clone();
                let path = asset.path.clone();
                let image = self.evidence.preview.as_ref().filter(|(p, _)| *p == path);
                buttons = buttons.child(
                    style::button(format!("{id}-preview"))
                        .ghost()
                        .label(if image.is_some() {
                            t!("ui.evidence.hide_preview")
                        } else {
                            t!("ui.evidence.preview")
                        })
                        .on_click(move |_, _, cx| {
                            let _ =
                                preview.update(cx, |ws, cx| ws.preview_capture(path.clone(), cx));
                        }),
                );
                if let Some((_, image)) = image {
                    row = row.child(
                        gpui_kit::img(image.clone())
                            .w_full()
                            .h(px(125.))
                            .object_fit(gpui_kit::ObjectFit::Contain),
                    );
                }
            }
        }
        if let Some(i) = index {
            if let Some(r) = slot.mapping(i) {
                row = row.child(div().text_color(theme.muted_foreground).child(tr(r.reason)));
                if r.total > r.candidates.len() {
                    row = row.child(tf!(
                        "ui.evidence.showing_of_refine_the_binding",
                        p0 = r.candidates.len(),
                        p1 = r.total
                    ));
                }
                for (n, hit) in r.candidates.iter().enumerate() {
                    let jump = workspace.clone();
                    let hit = hit.clone();
                    let frame = hit
                        .frame_id
                        .map_or_else(String::new, |f| format!("#{f} · "));
                    let queue = hit.queue.as_deref().unwrap_or_default();
                    let time = format_duration(hit.start_ns as f64, self.prefs.time_unit);
                    row = row.child(
                        style::button(format!("{id}-hit-{n}"))
                            .ghost()
                            .label(format!("↳ {frame}{queue} {time}"))
                            .on_click(move |_, _, cx| {
                                let _ =
                                    jump.update(cx, |ws, cx| ws.reveal_candidate(side, &hit, cx));
                            }),
                    );
                }
            }
            if let Some(edit) = self
                .evidence
                .edit
                .as_ref()
                .filter(|e| e.side == side && e.path == asset.path && &e.selection == context)
            {
                let save = workspace.clone();
                let cancel = workspace.clone();
                if asset.kind == ManifestAssetKind::RenderDoc {
                    row = row.child(Input::new(&edit.event).small().h(px(24.)));
                }
                if asset.binding.is_some() {
                    row = row.child(t!("ui.evidence.replace_existing_association_with"));
                }
                buttons = buttons
                    .child(
                        style::button(format!("{id}-save"))
                            .secondary()
                            .label(t!("ui.evidence.save_binding"))
                            .on_click(move |_, _, cx| {
                                let _ = save.update(cx, |ws, cx| {
                                    ws.status_message = Some(match ws.save_link(side, i, cx) {
                                        Ok(()) => t!("ui.evidence.association_saved").to_owned(),
                                        Err(e) => tf!(
                                            "ui.evidence.could_not_bind",
                                            e = tr(&e.to_string())
                                        ),
                                    });
                                    ws.refresh_evidence(cx);
                                });
                            }),
                    )
                    .child(
                        style::button(format!("{id}-cancel"))
                            .ghost()
                            .label(t!("ui.evidence.cancel"))
                            .on_click(move |_, _, cx| {
                                let _ = cancel.update(cx, |ws, cx| {
                                    ws.evidence.edit = None;
                                    ws.refresh_evidence(cx);
                                });
                            }),
                    );
            } else if context.can_bind()
                && slot.manifest.as_ref().is_some_and(|f| f.is_file())
                && !slot.session.metadata.ambiguous_stream
            {
                let bind = workspace.clone();
                buttons = buttons.child(
                    style::button(format!("{id}-bind"))
                        .ghost()
                        .label(if context.location.marker_path.is_empty() {
                            t!("ui.evidence.bind_frame")
                        } else {
                            t!("ui.evidence.bind_pass")
                        })
                        .on_click(move |_, window, cx| {
                            let _ = bind.update(cx, |ws, cx| ws.edit_link(side, i, window, cx));
                        }),
                );
            }
        }
        row.child(buttons).into_any_element()
    }
}

fn action_label(action: ToolAction) -> String {
    match action {
        ToolAction::MissingFile => t!("ui.evidence.file_missing").into(),
        ToolAction::MissingTool(kind) => tf!("ui.evidence.not_detected", v = kind.display_name()),
        ToolAction::Unsupported(kind) => {
            tf!(
                "ui.evidence.unavailable_on_this_platform",
                v = kind.display_name()
            )
        }
        ToolAction::InEcho => t!("ui.evidence.timing_data_view_in_echo").into(),
        ToolAction::Attachment => t!("ui.evidence.attachment_no_viewer").into(),
        ToolAction::Open(kind) => tf!("ui.evidence.open", v = kind.display_name()),
        ToolAction::Locate(id) => tf!("ui.evidence.locate_eid", id = id),
    }
}
