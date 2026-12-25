"""Isolated RenderDoc replay. List events or find a single action in one trusted capture."""
import json
import sys
import renderdoc as rd


def check(result):
    if result != rd.ResultCode.Succeeded:
        raise RuntimeError(str(result))


class Worker:
    def __init__(self, controller):
        self.actions = {}
        structured = controller.GetStructuredFile()
        pending = [(a, None) for a in reversed(controller.GetRootActions())]
        while pending:
            action, parent = pending.pop()
            self.actions[action.eventId] = {
                "event": action.eventId, "parent": parent,
                "name": action.GetName(structured), "flags": str(action.flags),
                "draw_index_count": action.numIndices,
                "instances": action.numInstances,
            }
            pending.extend((a, action.eventId) for a in reversed(action.children))

    def process(self, request):
        event = request.get("event")
        if event is not None and event not in self.actions:
            raise ValueError("Action event not found")
        ids = [event] if event is not None else self.actions.keys()
        return {"actions": [self.actions[key] for key in ids]}


def run():
    capture = rd.OpenCaptureFile()
    controller = None
    try:
        check(capture.OpenFile(sys.argv[1], "", None))
        if not capture.LocalReplaySupport():
            raise RuntimeError("Local replay unsupported for this capture")
        result, controller = capture.OpenCapture(rd.ReplayOptions(), None)
        check(result)
        worker = Worker(controller)
        print(json.dumps(worker.process(json.loads(sys.argv[2])), allow_nan=False))
    finally:
        if controller is not None:
            controller.Shutdown()
        capture.Shutdown()


rd.InitialiseReplay(rd.GlobalEnvironment(), [])
try:
    try:
        run()
    except Exception as exc:
        print(json.dumps({"error": str(exc)}))
finally:
    rd.ShutdownReplay()
