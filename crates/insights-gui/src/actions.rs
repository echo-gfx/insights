//! Window-scoped actions and their default key bindings.
//!
//! The same actions drive the keyboard map and toolbar buttons that dispatch them.

use gpui_kit::{App, KeyBinding, actions};

actions!(
    insights,
    [
        ShowCommands,
        CopyMarkerRow,
        OpenTrace,
        AddSource,
        OpenComparison,
        OpenCompareBase,
        SwapComparison,
        RescanTools,
        FocusSearch,
        SearchNext,
        SearchPrev,
        EscapeDismiss,
        ToggleSidebar,
        ToggleInspector,
        ToggleBottomDrawer,
        ToggleTheme,
        GoWorkspace,
        GoCompare,
        GoSettings,
        TimelineZoomIn,
        TimelineZoomOut,
        TimelinePanLeft,
        TimelinePanRight,
        TimelineReset,
    ]
);

/// The keymap context set on the workspace root element.
pub(crate) const WORKSPACE_CONTEXT: &str = "Workspace";

/// Registers the default workspace key bindings.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-p", ShowCommands, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new(
            "ctrl-enter",
            WorkbenchCommand::OpenLinkedCapture,
            Some("Workspace && !Input && !Command"),
        ),
        KeyBinding::new(
            "ctrl-shift-c",
            WorkbenchCommand::CopyDebugContext,
            Some("Workspace && !Input && !Command"),
        ),
        KeyBinding::new("ctrl-c", CopyMarkerRow, Some("DataTable && !Input")),
        KeyBinding::new("ctrl-f", FocusSearch, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("f3", SearchNext, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("shift-f3", SearchPrev, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("escape", EscapeDismiss, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-i", ToggleInspector, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-j", ToggleBottomDrawer, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-o", OpenTrace, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-alt-o", AddSource, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-shift-o", OpenComparison, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-1", GoWorkspace, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-2", GoCompare, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-,", GoSettings, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-=", TimelineZoomIn, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl--", TimelineZoomOut, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("ctrl-0", TimelineReset, Some(WORKSPACE_CONTEXT)),
        KeyBinding::new("w", TimelineZoomIn, Some("Workspace && !Input && !Command")),
        KeyBinding::new(
            "s",
            TimelineZoomOut,
            Some("Workspace && !Input && !Command"),
        ),
        KeyBinding::new(
            "a",
            TimelinePanLeft,
            Some("Workspace && !Input && !Command"),
        ),
        KeyBinding::new(
            "d",
            TimelinePanRight,
            Some("Workspace && !Input && !Command"),
        ),
        KeyBinding::new("f", TimelineReset, Some("Workspace && !Input && !Command")),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, gpui_kit::Action)]
#[action(no_json)]
pub(crate) enum WorkbenchCommand {
    ExternalToolsSettings,
    CopyDebugContext,
    OpenLinkedCapture,
    DefaultLayout,
    FocusLayout,
    AnalysisLayout,
    CompareLayout,
    LockLayout,
    Timeline,
    Summary,
    CallTree,
    BottomUp,
    Slowest,
    Flows,
    Gaps,
    RestoreTracks,
    Link,
    AnchorBase,
    AnchorHead,
    AutoAlign,
    CompareRange,
    #[cfg(feature = "ui-perf")]
    Performance,
    #[cfg(feature = "ui-inspector")]
    InspectUi,
}
