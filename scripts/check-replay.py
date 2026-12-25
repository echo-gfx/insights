"""Exercise the replay protocol and cleanup with a driver-free API double."""
import json
import os
import pathlib
import struct
import subprocess
import sys
import tempfile

FAKE = """
from types import SimpleNamespace as Data
from pathlib import Path

ResultCode = Data(Succeeded=0)
GlobalEnvironment = ReplayOptions = Data
def InitialiseReplay(*args): pass
def ShutdownReplay(): Path("shutdown").touch()

def action(n, children):
    return Data(eventId=n, children=children, GetName=lambda _: 'Draw'+str(n),
                flags=1, numIndices=36, numInstances=2)

class Controller:
    def GetStructuredFile(self): return None
    def GetRootActions(self): return [action(1, [action(2, [])])]
    def Shutdown(self): Path("controller_closed").touch()

class OpenCaptureFile:
    def OpenFile(self, *args): return 0
    def OpenCapture(self, *args): return 0, Controller()
    def LocalReplaySupport(self): return True
    def Shutdown(self): Path("capture_closed").touch()
"""


def check():
    exe = pathlib.Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as directory:
        root = pathlib.Path(directory)
        (root / "renderdoc.py").write_text(FAKE)
        (root / "demo.rdc").write_bytes(struct.pack("<8sII16s", b"RDOC", 258, 32, b"v1.34"))
        cmd = [exe, "replay", "demo.rdc", "--python", sys.executable]
        env = dict(os.environ, PYTHONPATH=directory)
        for extra in [[], ["--event", "2"], ["--event", "404"]]:
            response = subprocess.run(cmd + extra, cwd=root, env=env, capture_output=True,
                                      text=True, timeout=20)
            if extra and extra[-1] == "404":
                assert response.returncode == 1 and "not found" in response.stderr
            else:
                assert response.returncode == 0, response.stderr
                data = json.loads(response.stdout)
                assert [a["event"] for a in data["actions"]] == ([2] if extra else [1, 2])
                assert data["actions"][-1]["parent"] == 1
                assert "replay_gpu_ns" not in data["actions"][-1]
            for name in ["shutdown", "controller_closed", "capture_closed"]:
                (root / name).unlink()

        # The Qt UI has a separate API. No event is selected on a wrong file,
        # a missing action or an action whose ID differs from the requested ID.
        from types import SimpleNamespace
        import runpy
        from unittest.mock import patch

        script = pathlib.Path(__file__).resolve().parents[1] / "crates/insights-tools/assets/locate.py"
        capture = root / "demo.rdc"
        other = root / "another.rdc"
        other.touch()
        for n, actual, action, confirmed, expected in [
            (2, capture, 2, 2, "selected 2"),
            (2, other, 2, 2, "Expected capture"),
            (3, capture, None, 3, "Event not found"),
            (3, capture, 7, 3, "Event not found"),
            (2, capture, 2, 1, "Viewer did not select"),
        ]:
            pending = []
            api = SimpleNamespace(
                IsCaptureLoaded=lambda: True, GetCaptureFilename=lambda: actual,
                GetAction=lambda eid: None if action is None else SimpleNamespace(eventId=action),
                SetEventID=lambda _, e, f, force: pending.append((e, f, force)),
                CurSelectedEvent=lambda: confirmed, CurEvent=lambda: confirmed)
            with patch.dict(os.environ, ECHO_RDC_FILE=str(capture), ECHO_RDC_EVENT=str(n),
                            ECHO_RDC_DIR=str(root)):
                runpy.run_path(str(script), init_globals={"pyrenderdoc": api})
            assert (root / "result").read_text().startswith(expected)
            assert pending == ([(n, n, True)] if actual == capture and action == n else [])


if __name__ == "__main__":
    check()
