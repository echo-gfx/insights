# CLI Reference

[Home](../README.md) · [Getting Started](getting-started.md) · [Workbench Guide](guide.md) · [Formats & Tools](tools.md) · [Engine Integration](capture.md) · [Validation](validation.md)

The `insights` binary provides both the desktop workbench (when built with the default `gui` feature) and headless commands for frame-pacing analysis, before/after comparison, manifest management, tool diagnostics, and RenderDoc event inspection.

## Synopsis and global options

```sh
insights [--lang <en|zh-CN|system>] [COMMAND]
```

Running `insights` with no subcommand launches the desktop GUI (or prints help in `--no-default-features` headless builds).

| Global flag | Values | Default | Description |
| --- | --- | --- | --- |
| `--lang` | `en`, `zh-CN`, `system` | `en` | Language for `--help` and human-readable Markdown output. Independent of desktop Settings. JSON keys, file paths, marker names, and event IDs are never translated. |
| `-h`, `--help` | — | — | Print help (localized when combined with `--lang`). |
| `-V`, `--version` | — | — | Print the binary version. |

### Exit codes

- `0`: Command completed normally. Echo Insights reports objective measurements rather than pass/fail verdicts—performance thresholds and regression gates belong in your project's test harness (consume `--format json`).
- `1`: Input, parsing, replay, or CLI usage error (details written to `stderr`).

### Output formats

Commands that accept `--format` (`analyze`, `compare`, `doctor`, `links`) share these options:

| Option | Values | Default | Description |
| --- | --- | --- | --- |
| `--format` | `markdown`, `json` | `markdown` | Use `json` for scripts and CI pipelines. |
| `-o`, `--output <FILE>` | path | stdout | Write output to `<FILE>` instead of standard output. |

---

## Subcommands

### `gui`

Launch the desktop workbench (requires the default `gui` Cargo feature).

```sh
insights gui [SOURCE] [--compare <HEAD>]
insights gui SOURCE --add-source <FILE>... [--offset-ns <SIGNED_NS>...]
```

- `SOURCE` — Optional trace file, manifest, or capture directory to open.
- `--compare <HEAD>` — Optional second recording to open directly in Compare view alongside `SOURCE`.
- `--add-source <FILE>` — Add another timeline from the same run to the primary timeline. Repeat the flag for each file or manifest. Requires `SOURCE` and conflicts with `--compare`.
- `--offset-ns <SIGNED_NS>` — Place the start of the corresponding added recording this many nanoseconds from the primary start. Positive values move it later and negative values move it earlier. Supply one flag per added source in the same order, or omit all offsets to use [clock metadata or uncalibrated starts](guide.md#multiple-recordings-from-one-run). An explicit zero sets a manual alignment.

```sh
insights gui fixtures/pacing.manifest.json
insights gui engine.tracy --add-source profile.jfr
insights gui fixtures/tutorial/base.json --add-source fixtures/tutorial/runtime.jfr.json --offset-ns 0
insights gui engine.tracy --add-source profile.jfr --add-source system.pftrace --offset-ns -2000000 --offset-ns 350000
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

#### Live sessions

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

---

### `analyze`

Analyze frame pacing, over-budget episodes, nearby normal reference frames, GPU coverage/gaps, and submission latency for a single recording, manifest, or capture directory.

```sh
insights analyze <PATH> [OPTIONS]
```

| Option | Default | Description |
| --- | --- | --- |
| `--fps <N>` | — | Target frame rate used to compute the frame budget (`1e9 / N` ns). Mutually exclusive with `--budget-ms`. |
| `--budget-ms <MS>` | `16.667` (60 FPS) | Explicit frame budget in milliseconds. Mutually exclusive with `--fps`. |
| `--warmup-frames <N>` | `0` | Minimum number of leading frames to exclude as warm-up (effective count is `max(metadata.warmup_frames, N)`). |
| `--top <N>` | `10` | Maximum number of anomalous episodes to report, sorted by worst frame duration. |
| `--no-cache` | `false` | Bypass local decode and replay caches (Perfetto, vendor CLI converters, `.rdc` replay) and force a fresh conversion. |
| `--format <FMT>` | `markdown` | `markdown` or `json`. |
| `-o`, `--output <FILE>` | stdout | Destination path. |

```sh
insights analyze fixtures/pacing.manifest.json --fps 60
insights analyze fixtures/frames.csv --warmup-frames 1 --budget-ms 16.667
insights analyze fixtures/pacing.manifest.json --format json
```

---

### `compare`

Compare Base and Head recordings by marker domain and full path, reporting mean and percentile deltas, added/removed markers, and frame-pacing summaries.

```sh
insights compare <BASE> <HEAD> [OPTIONS]
```

| Option | Default | Description |
| --- | --- | --- |
| `--domain <DOMAIN>` | `all` | Filter compared tracks: `all`, `cpu`, `gpu`, or `other`. |
| `--fps <N>` / `--budget-ms <MS>` | `16.667` ms | Frame budget for pacing summaries. |
| `--warmup-frames <N>` | `0` | Minimum warm-up frames skipped on each side. |
| `--no-cache` | `false` | Bypass local decode and replay caches (Perfetto, vendor CLI converters, `.rdc` replay) and force fresh conversions. |
| `--format <FMT>` | `markdown` | `markdown` or `json`. |
| `-o`, `--output <FILE>` | stdout | Destination path. |

```sh
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --domain gpu
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --format json
```

---

### `doctor`

Inspect built-in readers, desktop build status, detected external tools, RenderDoc replay backend availability, decode cache size, environment variables, and platform diagnostics (`perf_event_paranoid` on Linux, ETW reminder on Windows).

When a trace needs Trace Processor, interactive commands offer to download Perfetto and retry. For unattended runs set `INSIGHTS_AUTO_DOWNLOAD_TRACE_PROCESSOR=1`. See [installation scopes and discovery order](guide.md#language-preferences-and-external-tool-paths).

```sh
insights doctor [--download-trace-processor [--all-users]] [--clear-cache] [--format <markdown|json>] [-o <FILE>]
```

| Option | Description |
| --- | --- |
| `--download-trace-processor` | Install or repair the current user's Perfetto suite, including `trace_processor_shell` (Apache-2.0). The CLI and desktop share the same verified installation. |
| `--all-users` | Use with `--download-trace-processor` to install for everyone on this computer. Windows requests administrator approval. Linux uses `pkexec` or accepts the command from a root shell. |
| `--clear-cache` | Clear cached decode and replay artifacts (`perfetto`, `nsys`, `utrace`, `pix`, `pix-timing`, `tracy`, `jfr`, `ngfx`, `etl`, `rdc`) without removing downloaded tool binaries. |

```sh
insights doctor
insights doctor --download-trace-processor
insights doctor --clear-cache
insights --lang zh-CN doctor
insights doctor --format json
```

---

### `bundle`

Scan direct children of a capture directory and write an `insights.manifest.json` file (fails rather than overwriting an existing manifest). Prints the written manifest path to stdout.

```sh
insights bundle <DIRECTORY> [--primary <PATH>]
```

- `--primary <PATH>` — Explicitly mark which file in `<DIRECTORY>` is the primary timeline.

```sh
insights bundle captures --primary trace.json
```

---

### `links`

Inspect linked captures in a manifest or capture directory, reporting file resolution, binding provenance, and candidate match counts.

```sh
insights links <PATH> [--format <markdown|json>] [-o <FILE>]
```

```sh
insights links captures --format json
```

---

### `bind`

Save or update a manual binding on a linked asset inside an existing manifest (preserving unrelated extension fields on other assets).

```sh
insights bind <MANIFEST> <ASSET> --frame <N> [OPTIONS]
```

| Option | Required | Description |
| --- | --- | --- |
| `--frame <N>` | Yes | Frame number in the primary recording. |
| `--event <EID>` | No | RenderDoc event ID (1-based, scoped to that `.rdc`). If you specify a marker, its path must match exactly. |
| `--pass-id <ID>` | No | Engine pass identifier. |
| `--queue <NAME>` | No | Queue or track name (e.g., `"Graphics Queue"`). |
| `--marker <SEGMENT>` | No | Marker path segment. Repeat the flag for nested paths (`--marker Shadow --marker Cascade0`). |
| `--occurrence <N>` | No | 0-based index when multiple identical markers occur in the same frame. |
| `--domain <DOMAIN>` | No | Marker searches default to `gpu`. Use `all` to search every domain, or select `cpu`, `gpu`, or `other`. |

```sh
insights bind captures/insights.manifest.json frame.rdc \
  --frame 70 --domain gpu --queue "Graphics Queue" \
  --marker GBuffer --occurrence 0 --event 345
```

---

### `replay`

Replay a trusted `.rdc` file locally and emit its extracted action tree (or a single event) as pretty-printed JSON.

```sh
insights replay <PATH> [OPTIONS]
```

| Option | Default | Description |
| --- | --- | --- |
| `--python <ABS_PATH>` | auto | Absolute path to a Python executable that can `import renderdoc` (bypasses cache when specified). |
| `--event <EID>` | all actions | Query a single RenderDoc action ID instead of listing the entire action tree. |
| `--no-cache` | `false` | Replay without reading or updating the local disk cache. |
| `-o`, `--output <FILE>` | stdout | Write JSON output to `<FILE>`. |

Without `--python`, Echo selects the first working backend in order: `INSIGHTS_RENDERDOC_PYTHON` (env var or Settings override) → a Python interpreter on `PATH` that can `import renderdoc` → installed `qrenderdoc`. See [Engine Integration and RenderDoc Event Queries](capture.md#querying-renderdoc-captures-from-the-cli) for details.

```sh
insights replay scene.rdc --event 345 -o event.json
insights replay scene.rdc --python /usr/bin/python3 --no-cache
```

---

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
| `INSIGHTS_AUTO_DOWNLOAD_TRACE_PROCESSOR` | Set to `1` / `true` to auto-download SHA-256 verified `trace_processor_shell` in non-interactive CLI runs |
| `INSIGHTS_PIXTOOL` | Path to `pixtool` (Windows PIX GPU Capture CSV export) |
| `INSIGHTS_PIX_STORAGE` | Absolute path to a trusted `PixStorage.dll` on Windows (runs inside an isolated child subprocess) |
| `INSIGHTS_NGFX_TRACE` | Optional path to `ngfx-trace` (subprocess-isolated `.ngfx-gputrace` timeline decoder) |
| `INSIGHTS_CONVERTER_TIMEOUT_SECS` | Subprocess timeout in seconds for external CLI converters (default: `180`) |

### Discovered capture collectors

Echo Insights detects installed capture tools for diagnostics in `insights doctor` and **Settings → External tools** (it does not orchestrate live capture sessions): `INSIGHTS_RENDERDOCCMD`, `INSIGHTS_RDP`, `INSIGHTS_TRACY_CAPTURE`, `INSIGHTS_NSYS`, `INSIGHTS_PRESENTMON` (Windows), `INSIGHTS_MANGOHUD` (Linux), and `INSIGHTS_PERFETTO`.
