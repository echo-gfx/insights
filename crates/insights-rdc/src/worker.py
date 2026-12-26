"""Isolated RenderDoc replay extractor.

Runs either under:
1. A standalone Python interpreter with the `renderdoc` module (`--standalone`), or
2. `qrenderdoc --python <script.py>` (`ECHO_RDC_MODE=qrenderdoc`), which executes
   headlessly before the Qt main window opens.
"""
import json
import math
import os
import sys

SCHEMA_VERSION = 1

STANDARD_COUNTERS = [
    "InputVerticesRead",
    "IAPrimitives",
    "VSInvocations",
    "PSInvocations",
    "CSInvocations",
    "SamplesPassed",
    "RasterizedPrimitives",
]


def _check(rd, result):
    if result != rd.ResultCode.Succeeded:
        raise RuntimeError(str(result))


def _enum_name(enum_cls, val):
    if enum_cls is not None:
        for name in dir(enum_cls):
            if name.startswith("_"):
                continue
            try:
                if getattr(enum_cls, name) == val:
                    return name
            except Exception:
                pass
    text = str(val)
    if "." in text:
        return text.rsplit(".", 1)[-1]
    return text


def _flag_names(enum_cls, val):
    if enum_cls is not None and isinstance(val, int):
        parts = []
        for name in sorted(dir(enum_cls)):
            if name.startswith("_") or name in ("NoFlags", "All"):
                continue
            try:
                bit = getattr(enum_cls, name)
                if isinstance(bit, int) and bit > 0 and (bit & (bit - 1)) == 0 and (val & bit):
                    parts.append(name)
            except Exception:
                pass
        if parts:
            return " | ".join(parts)
    return str(val)


def _local_replay_supported(rd, support):
    rs = getattr(rd, "ReplaySupport", None)
    if rs is not None and hasattr(rs, "Unsupported"):
        return support != rs.Unsupported
    return bool(support)


def _action_category(rd, action):
    flags = getattr(action, "flags", 0)
    af = getattr(rd, "ActionFlags", None)
    if af is not None:
        try:
            if flags & getattr(af, "Drawcall", 0):
                return "Draw"
            if flags & getattr(af, "Dispatch", 0):
                return "Dispatch"
            if flags & getattr(af, "Clear", 0):
                return "Clear"
            if flags & getattr(af, "Copy", 0):
                return "Copy"
            if flags & getattr(af, "Resolve", 0):
                return "Resolve"
            if flags & getattr(af, "Present", 0):
                return "Present"
            if flags & getattr(af, "BeginPass", 0):
                return "RenderPass"
            if flags & getattr(af, "PushMarker", 0):
                return "Marker"
        except TypeError:
            pass
    text = str(flags)
    for key in ("Drawcall", "Dispatch", "Clear", "Copy", "Resolve", "Present", "BeginPass", "PushMarker"):
        if key in text:
            return {
                "Drawcall": "Draw",
                "BeginPass": "RenderPass",
                "PushMarker": "Marker",
            }.get(key, key)
    return "Action"


def _signed_from_unsigned(raw_u, bits):
    sign_bit = 1 << (bits - 1)
    mask = (1 << bits) - 1
    raw_u &= mask
    return raw_u - (1 << bits) if (raw_u & sign_bit) else raw_u


def _counter_value(rd, desc, result):
    val = result.value
    comp = getattr(rd, "CompType", None)
    rtype = getattr(desc, "resultType", None)
    width = int(getattr(desc, "resultByteWidth", 8))
    if comp is not None and rtype == getattr(comp, "Float", object()):
        raw = float(val.d if width >= 8 else val.f)
    elif comp is not None and rtype == getattr(comp, "SInt", object()):
        if width >= 8:
            if hasattr(val, "s64"):
                raw = float(val.s64)
            elif hasattr(val, "u64"):
                raw = float(_signed_from_unsigned(int(val.u64), 64))
            else:
                return None
        else:
            if hasattr(val, "s32"):
                raw = float(val.s32)
            elif hasattr(val, "u32"):
                raw = float(_signed_from_unsigned(int(val.u32), 32))
            else:
                return None
    elif comp is not None and rtype == getattr(comp, "UInt", object()):
        raw = float(val.u64 if width >= 8 else val.u32)
    else:
        for attr in ("d", "f", "u64", "u32", "s64", "s32"):
            if hasattr(val, attr):
                raw = float(getattr(val, attr))
                break
        else:
            return None
    if not math.isfinite(raw):
        return None
    return raw


def _counter_unit(rd, desc):
    unit = getattr(desc, "unit", None)
    if unit is None:
        return None
    name = _enum_name(getattr(rd, "CounterUnit", None), unit)
    mapping = {
        "Absolute": "count",
        "Seconds": "s",
        "Percentage": "%",
        "Ratio": "ratio",
        "Bytes": "bytes",
        "Cycles": "cycles",
        "Hertz": "Hz",
        "Volt": "V",
        "Celsius": "C",
    }
    return mapping.get(name, name.lower())


def _extract_resolution(rd, controller):
    if not hasattr(controller, "GetTextures"):
        return None
    try:
        textures = controller.GetTextures()
    except Exception:
        return None
    cat_enum = getattr(rd, "TextureCategory", None)
    swap_bit = getattr(cat_enum, "SwapBuffer", 0) if cat_enum is not None else 0
    color_bit = getattr(cat_enum, "ColorTarget", 0) if cat_enum is not None else 0
    best = None
    for tex in textures:
        w = int(getattr(tex, "width", 0))
        h = int(getattr(tex, "height", 0))
        if w <= 0 or h <= 0:
            continue
        flags = getattr(tex, "creationFlags", 0)
        try:
            if swap_bit and (flags & swap_bit):
                return f"{w}x{h}"
            if color_bit and (flags & color_bit) and best is None:
                best = f"{w}x{h}"
        except TypeError:
            if best is None:
                best = f"{w}x{h}"
    return best


def _extract_api_info(rd, controller, api_hint=None):
    api = None
    gpu = None
    if hasattr(controller, "GetAPIProperties"):
        try:
            props = controller.GetAPIProperties()
            pt = getattr(props, "pipelineType", None)
            if pt is not None:
                api = _enum_name(getattr(rd, "GraphicsAPI", None), pt)
            vendor = getattr(props, "vendor", None)
            if vendor is not None:
                vname = _enum_name(getattr(rd, "GPUVendor", None), vendor)
                if vname and vname not in ("Unknown", "Software"):
                    gpu = vname
        except Exception:
            pass
    if api is None and api_hint:
        api = api_hint
    # RenderDoc's CaptureFile.DriverName() reports the graphics API (e.g. Vulkan/D3D12),
    # not the OS GPU driver version, so keep `driver` unset rather than conflating them.
    return api, gpu, None


def extract(rd, controller, request, api_hint=None):
    structured = controller.GetStructuredFile()
    action_flags_cls = getattr(rd, "ActionFlags", None)
    actions = []
    actions_by_eid = {}
    pending = [(a, None) for a in reversed(controller.GetRootActions())]
    while pending:
        action, parent = pending.pop()
        eid = int(action.eventId)
        dispatch_raw = getattr(action, "dispatchDimension", None)
        if dispatch_raw is not None:
            dispatch = [int(x) for x in dispatch_raw][:3]
            while len(dispatch) < 3:
                dispatch.append(0)
        else:
            dispatch = [0, 0, 0]
        entry = {
            "event": eid,
            "parent": parent,
            "name": action.GetName(structured),
            "flags": _flag_names(action_flags_cls, action.flags),
            "category": _action_category(rd, action),
            "draw_index_count": int(getattr(action, "numIndices", 0)),
            "instances": int(getattr(action, "numInstances", 0)),
        }
        if any(d > 0 for d in dispatch):
            entry["dispatch"] = dispatch
        actions.append(entry)
        actions_by_eid.setdefault(eid, entry)
        pending.extend((a, eid) for a in reversed(action.children))

    requested_event = request.get("event")
    if requested_event is not None and requested_event not in actions_by_eid:
        raise ValueError("Action event not found")

    timing_available = False
    counter_defs = []
    want_timings = bool(request.get("timings", True))
    want_counters = bool(request.get("counters", True))

    if (want_timings or want_counters) and hasattr(controller, "EnumerateCounters") and hasattr(controller, "FetchCounters"):
        gpu_counter = getattr(rd, "GPUCounter", None)
        if gpu_counter is not None:
            try:
                avail = list(controller.EnumerateCounters())
            except Exception:
                avail = []
            avail_set = set(avail)
            dur_enum = getattr(gpu_counter, "EventGPUDuration", None)
            selected = []
            if want_timings and dur_enum is not None and dur_enum in avail_set:
                selected.append(dur_enum)
                timing_available = True
            named_counters = {}
            if want_counters:
                for cname in STANDARD_COUNTERS:
                    cenum = getattr(gpu_counter, cname, None)
                    if cenum is not None and cenum in avail_set:
                        selected.append(cenum)
                        named_counters[cenum] = cname
            if selected:
                descs = {}
                for cenum in selected:
                    try:
                        desc = controller.DescribeCounter(cenum)
                        descs[cenum] = desc
                        if cenum in named_counters:
                            counter_defs.append({
                                "name": named_counters[cenum],
                                "unit": _counter_unit(rd, desc),
                            })
                    except Exception:
                        pass
                try:
                    results = controller.FetchCounters(selected)
                except Exception:
                    results = []
                    timing_available = False
                for res in results:
                    target = actions_by_eid.get(int(res.eventId))
                    if target is None:
                        continue
                    desc = descs.get(res.counter)
                    if desc is None:
                        continue
                    val = _counter_value(rd, desc, res)
                    if val is None:
                        continue
                    if dur_enum is not None and res.counter == dur_enum:
                        target["gpu_ns"] = max(0, int(round(val * 1e9)))
                    elif res.counter in named_counters:
                        target.setdefault("counters", {})[named_counters[res.counter]] = val

    api, gpu, driver = _extract_api_info(rd, controller, api_hint)
    resolution = _extract_resolution(rd, controller)

    if requested_event is not None:
        out_actions = [actions_by_eid[requested_event]]
    else:
        out_actions = actions

    return {
        "schema_version": SCHEMA_VERSION,
        "api": api,
        "gpu": gpu,
        "driver": driver,
        "resolution": resolution,
        "timing_available": timing_available,
        "counters": counter_defs,
        "actions": out_actions,
    }


def _write_atomic(out_path, payload):
    data = json.dumps(payload, allow_nan=False)
    if out_path == "-":
        print(data)
        sys.stdout.flush()
        return
    pending = out_path + ".tmp"
    with open(pending, "w", encoding="utf-8") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(pending, out_path)


def _open_and_extract(rd, capture_path, out_path, request, skip_shutdown=False):
    capture = rd.OpenCaptureFile()
    controller = None
    try:
        _check(rd, capture.OpenFile(capture_path, "", None))
        if not _local_replay_supported(rd, capture.LocalReplaySupport()):
            raise RuntimeError("Local replay unsupported for this capture")
        api_hint = capture.DriverName() if hasattr(capture, "DriverName") else None
        result, controller = capture.OpenCapture(rd.ReplayOptions(), None)
        _check(rd, result)
        payload = extract(rd, controller, request, api_hint=api_hint)
        _write_atomic(out_path, payload)
        return True
    except Exception as exc:
        _write_atomic(out_path, {"error": str(exc)})
        return False
    finally:
        if not skip_shutdown:
            if controller is not None:
                controller.Shutdown()
            capture.Shutdown()


def _run_standalone():
    import renderdoc as rd

    capture_path = sys.argv[2]
    out_path = sys.argv[3]
    request = json.loads(sys.argv[4])

    rd.InitialiseReplay(rd.GlobalEnvironment(), [])
    try:
        ok = _open_and_extract(rd, capture_path, out_path, request)
    finally:
        rd.ShutdownReplay()
    if not ok:
        sys.exit(1)


def _run_qrenderdoc():
    out_path = os.environ.pop("ECHO_RDC_OUT", None)
    ok = False
    try:
        import renderdoc as rd

        capture_path = os.environ.pop("ECHO_RDC_FILE")
        if not out_path:
            raise RuntimeError("Missing ECHO_RDC_OUT environment variable")
        request = json.loads(os.environ.pop("ECHO_RDC_REQ", "{}"))
        # `os._exit` tears down the process immediately below; skip driver/Qt
        # Shutdown() calls that can deadlock on Windows after atomic output write.
        ok = _open_and_extract(rd, capture_path, out_path, request, skip_shutdown=True)
    except Exception as exc:
        if out_path:
            try:
                _write_atomic(out_path, {"error": str(exc)})
            except Exception:
                pass
        ok = False
    finally:
        # Always exit immediately before qrenderdoc opens its main GUI window.
        os._exit(0 if ok else 1)


if os.environ.get("ECHO_RDC_MODE") == "qrenderdoc":
    _run_qrenderdoc()
elif len(sys.argv) >= 5 and sys.argv[1] == "--standalone":
    _run_standalone()
