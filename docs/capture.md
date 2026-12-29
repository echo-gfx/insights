# Engine Integration and RenderDoc Event Queries

[Home](../README.md) · [Getting Started](getting-started.md) · [Workbench Guide](guide.md) · [CLI Reference](cli.md) · [Formats & Tools](tools.md) · [Validation](validation.md)

Echo Insights focuses on analysis, comparison, and native viewer bridging; it does not ship a capture orchestrator or standalone C SDK. Recordings from vendor tools (Perfetto, Tracy, RGP, Nsight Systems SQLite, PIX Timing Capture, PresentMon, MangoHud, and RenderDoc) open directly. Custom engines can emit the Chrome Trace JSON extension below to unlock full frame boundaries, submission latency, pass identity, counters, and resource activity without writing a custom parser.

## Chrome Trace JSON extension

Echo reads standard Chrome Trace Event JSON (plain `.json` or gzip-compressed `.json.gz`). The top-level object accepts an optional `insights` metadata block alongside the standard `traceEvents` array.

- Timestamps (`ts`) and durations (`dur`) are in **microseconds**.
- GPU queue timestamps must already be calibrated to the same CPU clock domain.

```json
{
  "insights": {
    "run_id": "run-001",
    "scenario": "Street",
    "capture_mode": "normal",
    "frame_source": "engine",
    "warmup_frames": 20
  },
  "traceEvents": [
    { "ph": "M", "name": "thread_name", "pid": 1, "tid": 1, "args": { "name": "Render thread" } },
    { "ph": "M", "name": "thread_name", "pid": 1, "tid": 2, "args": { "name": "Graphics Queue" } },
    { "ph": "X", "pid": 1, "tid": 1, "name": "Frame", "cat": "insights.frame", "ts": 0.0, "dur": 16667.0, "args": { "frame_id": 1, "domain": "cpu" } },
    { "ph": "X", "pid": 1, "tid": 1, "name": "QueueSubmit", "ts": 3.0, "dur": 2.0, "args": { "domain": "cpu", "submit_id": 1, "frame_id": 1 } },
    { "ph": "X", "pid": 1, "tid": 2, "cat": "gpu", "name": "GBuffer", "ts": 10.0, "dur": 5000.0, "args": { "domain": "gpu", "pass_id": 9, "frame_id": 1, "submit_id": 1 } },
    { "ph": "C", "pid": 1, "tid": 1, "name": "DrawCalls", "ts": 0.0, "args": { "value": 420, "unit": "count" } },
    { "ph": "i", "s": "p", "pid": 1, "tid": 1, "name": "Street", "cat": "insights.checkpoint", "ts": 0.0 },
    { "ph": "i", "s": "p", "pid": 1, "tid": 1, "name": "Create", "cat": "insights.resource", "ts": 7.0, "args": { "resource_id": 1, "bytes": 1048576, "created": true } }
  ]
}
```

### Supported extension categories and fields

| Category / Field | Purpose |
| --- | --- |
| `cat: "insights.frame"` (or `name: "Frame"`) + `args.frame_id` | Defines explicit frame boundaries and stable frame numbers (`X` or `B`/`E` events). |
| `args.domain` (`"cpu"` / `"gpu"`) | Separates CPU threads from GPU queue tracks explicitly (otherwise GPU categories or queue names are inferred). |
| `args.pass_id`, `args.frame_id` | Identifies a pass stably across queues and when binding native captures. |
| `args.submit_id` | Links a CPU submission slice to its corresponding GPU workload to compute submit-to-GPU latency. |
| `ph: "C"` + `args.value` / `args.unit` | Records counter samples (e.g., `DrawCalls`, GPU clock, VRAM). Multiple numeric fields under `args` create separate counter tracks. |
| `cat: "insights.checkpoint"` | Marks scene or phase boundaries so spike analysis picks normal reference frames from the same phase. |
| `cat: "insights.resource"` + `args.resource_id`, `args.bytes`, `args.created` | Records resource allocations and releases to surface allocation pressure during frame spikes. |

Place your emitted trace alongside the native captures (`.rdc`, `.rgp`, etc.), drop the directory into Echo and click **Save manifest** in the Inspector. If the folder has several timelines, set `"primary": true` on the intended trace in `insights.manifest.json`. See [Binding captures in the workbench](guide.md#binding-captures-in-the-workbench).

## Calibrating Tracy and JFR from the same run

If your engine can timestamp a frame boundary in both clock domains, record the Unix time in nanoseconds close to the Tracy frame mark. Subtract the frame's **local start in Echo** from the Unix timestamp. The result estimates the Unix time of Tracy's local zero. Take several readings across the run and check how much the offsets vary, especially near the slow frame. Include clock resolution, the delay between the two readings and any drift when estimating uncertainty.

Use one manifest per primary timeline. The following values come from [a local test run](validation.md#tracy-and-jfr-on-one-time-axis). Replace the run identifier, origin and uncertainties with your own measurements.

`engine.manifest.json`

```json
{
  "schema_version": 1,
  "name": "Engine",
  "metadata": {
    "run_id": "live-jni",
    "clock_id": "unix_realtime",
    "clock_origin_ns": 1798381718940105908,
    "clock_error_ns": 250000
  },
  "assets": [{"kind": "tracy", "path": "engine.tracy", "primary": true}]
}
```

`runtime.manifest.json`

```json
{
  "schema_version": 1,
  "name": "JVM",
  "metadata": {"run_id": "live-jni", "clock_error_ns": 250000},
  "assets": [{"kind": "jfr", "path": "runtime.jfr", "primary": true}]
}
```

The [JFR importer](tools.md#jdk-flight-recorder) takes `clock_id` and `clock_origin_ns` from the earliest imported timestamp on the Unix clock. The wall-clock time when the recording was started can differ from that timestamp. Conflicting manifest values cause an import error.

```sh
insights gui engine.manifest.json --add-source runtime.manifest.json
```

Check the **Clock ±…** badge before drawing conclusions. Echo applies a constant offset only when both run and clock identifiers agree and the combined uncertainty is at most 1 ms. If you cannot bound the uncertainty, leave the field unset and use [manual alignment](guide.md#check-the-clocks). A clock step during the run can invalidate a constant offset. Check another known instant near the frame of interest.

## Querying RenderDoc captures from the CLI

Inspect the full action tree or query a single action ID in a trusted `.rdc` file without opening the GUI:

```sh
insights replay scene.rdc --event 345 -o event.json
```

Backend resolution order:

1. Explicit `--python /absolute/path/to/python` (always bypasses the local disk cache).
2. `INSIGHTS_RENDERDOC_PYTHON` (environment variable or saved Settings path) pointing to an interpreter that can `import renderdoc`.
3. Auto-probed Python interpreter on `PATH` that can `import renderdoc`.
4. Installed `qrenderdoc` (`INSIGHTS_QRENDERDOC`, Settings, `PATH`, or standard install directories).

Omit `--event` to export the full action tree, and pass `--no-cache` to force a fresh replay (see [`insights replay`](cli.md#replay) for all flags and cache environment variables). Every query shuts down its replay controller and capture handle before exiting.

Desktop EID navigation uses `qrenderdoc`'s built-in Python UI API directly and does not require `INSIGHTS_RENDERDOC_PYTHON`. To inspect an `.rdc` capture as a session (using replay when available, or falling back to header + thumbnail), run `insights analyze scene.rdc`. Only replay trusted captures.
