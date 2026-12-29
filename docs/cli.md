# CLI Reference

[Home](../README.md) · [Getting Started](getting-started.md) · [Workbench Guide](guide.md) · [Formats & Tools](tools.md) · [Engine Integration](capture.md) · [Validation](validation.md)

Run `insights` to open the desktop workbench. A [headless build](../README.md#build-options) prints help when invoked without arguments. Use `insights <command> --help` for options.

`analyze`, `compare`, `doctor` and `replay` write JSON to stdout or to `-o FILE` (`--output FILE`). Success returns `0`. Usage, input and processing errors return `1` with details on stderr.

## `gui`

Open a trace, manifest or directory. Use the Inspector to [save a manifest, inspect linked captures and bind a frame or pass](guide.md#binding-captures-in-the-workbench).

```sh
insights gui fixtures/pacing.manifest.json
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
insights gui engine.tracy --add-source profile.jfr --offset-ns -2000000
```

Use `--compare HEAD` for two runs. For [recordings from the same run](guide.md#multiple-recordings-from-one-run), repeat `--add-source PATH`. Supply one signed `--offset-ns NS` per added source in order, or omit all offsets to use clock metadata. Explicit zero aligns the starts.

### Live sessions

```sh
insights gui --jfr-pid 12345
insights gui --tracy 127.0.0.1:8086 --jfr-pid 12345
insights gui --tracy 127.0.0.1:8086 --launch ./game --target-arg=--profile --no-jfr
```

- `--tracy HOST:PORT` connects to a target built with `TRACY_ON_DEMAND`.
- `--jfr-pid PID` attaches to a running local JVM using JDK 17+.
- `--launch PATH` starts a process and attaches JFR by default. Repeat `--target-arg ARG` to pass arguments. For a native target, combine `--launch` and `--tracy` with `--no-jfr`.

The first source to deliver data opens the shared timeline. It follows the last five seconds by default. When live sources start far apart, the view widens to show both streams without changing their clock alignment. Zoom to set your own time span or pan away from the newest events to inspect history. Older events leave the rolling window as it fills. Use `F3` and `Shift+F3` to move between search hits as new events arrive.

Stop live capture from the toolbar to inspect the retained data. When the clocks lack calibration, pin the same event in both timelines to align them.

## `analyze`

Measure frame pacing, spikes, nearby reference frames, counters and queue timings for a trace, manifest or directory. `--top N` limits the report to the N worst episodes (default 10).

```sh
insights analyze fixtures/pacing.manifest.json --fps 60
insights analyze fixtures/frames.csv --warmup-frames 1 --budget-ms 16.667 -o analysis.json
```

Both `analyze` and `compare` accept these options.

| Option | Effect |
| --- | --- |
| `--fps N` or `--budget-ms MS` | Select one frame budget. The default is 60 FPS (16.67 ms). |
| `--warmup-frames N` | Skip at least N leading frames per recording. A larger warm-up in the metadata takes precedence. |
| `--no-cache` | Bypass local decode and replay caches. |

## `compare`

Compare Base and Head by frame time and full marker path. `--domain` selects `all` (default), `cpu`, `gpu` or `other`.

```sh
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --domain gpu
```

## `doctor`

Inspect reader availability, resolved tools, RenderDoc backends and cache usage. Linux also reports `perf_event_paranoid`.

```sh
insights doctor
insights doctor --download-trace-processor
insights doctor --clear-cache
```

`--download-trace-processor` installs or repairs Perfetto for the current user. For a system-wide installation, use [Settings → External tools](guide.md#external-tools). `--clear-cache` removes cached decodes and replays and keeps installed tools.

## `replay`

Export actions from a trusted RenderDoc capture. Use `--event EID` for a single action or `--no-cache` for a fresh replay. An explicit `--python` path selects an interpreter with RenderDoc bindings and bypasses the cache. See [RenderDoc event queries](capture.md#querying-renderdoc-captures-from-the-cli) for backend selection.

```sh
insights replay scene.rdc --event 345 -o event.json
insights replay scene.rdc --python /usr/bin/python3
```

## Environment variables

All executable overrides require an **absolute path** to an existing executable and take precedence over Settings overrides, `PATH`, and standard install directories.

### External viewers

| Variable | Tool | Notes |
| --- | --- | --- |
| `INSIGHTS_QRENDERDOC` | RenderDoc (`qrenderdoc`) | Viewer, EID navigation, and fallback `.rdc` replay backend |
| `INSIGHTS_TRACY` | Tracy Profiler | Opens `.tracy` captures |
| `INSIGHTS_RGP` | Radeon GPU Profiler | Opens `.rgp` captures |
| `INSIGHTS_NSYS_UI` | Nsight Systems | Opens `.nsys-rep` captures |
| `INSIGHTS_NGFX` | Nsight Graphics | Opens `.ngfx-capture`, `.ngfx-gputrace`, `.ngfx-bincap` |
| `INSIGHTS_PIX` | PIX on Windows | Opens `.wpix`, `.pix3` (Windows only) |
| `INSIGHTS_UNREAL` | Unreal Insights | Opens `.utrace` captures |
| `INSIGHTS_JMC` | JDK Mission Control | Opens `.jfr` captures |

### Replay, exporters, and storage

The CLI shares **Settings → General → Storage** with the desktop. The default cache root is `$XDG_CACHE_HOME/echo-insights`, `%LOCALAPPDATA%\echo-insights`, or `$HOME/.cache/echo-insights`. Each format has its own subfolder. Large temporary outputs use the same volume when writable, including during `--no-cache` runs.

A nonempty `INSIGHTS_<FORMAT>_CACHE_DIR` selects the exact folder for that format. Supported names are `PERFETTO`, `NSYS`, `UTRACE`, `PIX`, `TRACY`, `JFR`, `NGFX`, `ETL`, and `RDC`. Both PIX exporters use the same override. `insights doctor` and `--clear-cache` include these overrides. Changing the cache root leaves overridden locations in place. Clearing the cache removes only files with Echo Insights cache keys and the expected format extension.

| Variable | Purpose |
| --- | --- |
| `INSIGHTS_RENDERDOC_PYTHON` | Absolute path to a Python interpreter that can `import renderdoc` (preferred headless replay backend) |
| `INSIGHTS_RDC_CACHE_DIR` | Override the `.rdc` replay cache directory (default `rdc/` under the cache root) |
| `INSIGHTS_RDC_REPLAY_TIMEOUT_SECS` | Replay subprocess timeout in seconds (positive integer; default: `120`) |
| `INSIGHTS_TRACY_EXPORT` | Path to `tracy-csvexport` (fallback for `.tracy` versions outside native support) |
| `INSIGHTS_JFR` | Absolute path to the JDK `jfr` CLI for `.jfr` timeline export |
| `INSIGHTS_JAVA` | Absolute path to the JDK 17+ `java` launcher used for live JFR attach |
| `JAVA_HOME` | Absolute JDK directory. Echo checks its `bin` directory for `jfr` after `PATH` |
| `INSIGHTS_JFR_CACHE_DIR` | Override the cached JFR JSON export directory |
| `INSIGHTS_TRACE_PROCESSOR` | Path to Google's official `trace_processor_shell` (Perfetto SQL decoder) |
| `INSIGHTS_AUTO_DOWNLOAD_TRACE_PROCESSOR` | Set to `1` or `true` to install the verified Perfetto suite and retry when analysis needs a missing Trace Processor |
| `INSIGHTS_PIXTOOL` | Path to `pixtool` (Windows PIX GPU Capture CSV export) |
| `INSIGHTS_PIX_STORAGE` | Absolute path to a trusted `PixStorage.dll` on Windows (runs inside an isolated child subprocess) |
| `INSIGHTS_NGFX_TRACE` | Optional path to `ngfx-trace` (subprocess-isolated `.ngfx-gputrace` timeline decoder) |
| `INSIGHTS_CONVERTER_TIMEOUT_SECS` | Subprocess timeout in seconds for external CLI converters (default: `180`) |

### Discovered capture collectors

`insights doctor` and **Settings → External tools** check `INSIGHTS_RENDERDOCCMD`, `INSIGHTS_RDP`, `INSIGHTS_TRACY_CAPTURE`, `INSIGHTS_NSYS`, `INSIGHTS_PRESENTMON` (Windows), `INSIGHTS_MANGOHUD` (Linux), and `INSIGHTS_PERFETTO`. Live Tracy and JFR workbench options are documented under [`insights gui`](#gui).
