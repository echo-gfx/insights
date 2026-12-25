"""Run inside the RenderDoc UI, after the user requests event navigation."""
import os


def locate(ctx, capture, eid):
    if not ctx.IsCaptureLoaded() or not os.path.samefile(ctx.GetCaptureFilename(), capture):
        return "Expected capture is not loaded"
    # SetEventID can echo a non-existent ID. Check the actual action first.
    action = ctx.GetAction(eid)
    if action is None or action.eventId != eid:
        return "Event not found in this capture"
    ctx.SetEventID([], eid, eid, True)
    if ctx.CurSelectedEvent() != eid or ctx.CurEvent() != eid:
        return "Viewer did not select the requested event"
    # --ui-python activates the scripting tab. Return focus to the capture.
    if hasattr(ctx, "ShowTextureViewer"):
        ctx.ShowTextureViewer()
    return "selected " + str(eid)


folder = os.environ.pop("ECHO_RDC_DIR")
try:
    result = locate(pyrenderdoc, os.environ.pop("ECHO_RDC_FILE"),
                    int(os.environ.pop("ECHO_RDC_EVENT")))
except Exception:
    result = "RenderDoc UI could not verify event selection"
pending = os.path.join(folder, "pending")
if os.path.isdir(folder):
    with open(pending, "x", encoding="utf-8") as stream:
        stream.write(result)
    os.replace(pending, os.path.join(folder, "result"))
