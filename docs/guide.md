# Workbench Guide

[Home](../README.md) · [Getting Started](getting-started.md) · [CLI Reference](cli.md) · [Formats & Tools](tools.md) · [Engine Integration](capture.md) · [Validation](validation.md)

| What you want to do | Section |
| --- | --- |
| Open traces, navigate timelines, restore panels, configure paths | [Navigation, shortcuts, and settings](#navigation-shortcuts-and-settings) |
| Interpret frame-pacing spikes, queue coverage, gaps, and submit latency | [Frame pacing and queue metrics](#frame-pacing-and-queue-metrics) |
| Bind a frame or GPU pass to RenderDoc or another native viewer | [Linking captures to external viewers](#linking-captures-to-external-viewers) |
| Align two recordings, pin anchors, and compare a time window | [Comparing recordings](#comparing-recordings) |
| Configure CSV/JSON column mappings or filter PresentMon and Perfetto sources | [Import formats and source filters](#import-formats-and-source-filters) |

## Navigation, shortcuts, and settings

Click the recording name in the title bar (or **Open trace…**) to open the session menu, browse recent files, inspect session metadata, or jump to external tool settings. You can also drag and drop a file or capture directory into the window; dropping two recordings opens the comparison view directly.

### Keyboard and mouse shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` / `Ctrl+Shift+O` | Open a recording / open a comparison recording |
| `Ctrl+1` / `Ctrl+2` | Switch to Timeline / Compare view |
| `Ctrl+,` | Open Settings |
| `Ctrl+F` | Find slices on the Timeline view (or open the command palette on other views) |
| `F3` / `Shift+F3` | Jump to next / previous match (spans both sides in Compare view) |
| `Esc` | Clear active search, range measurement, or selection |
| `W` / `S` or `Ctrl+=` / `Ctrl+-` | Zoom in / zoom out (`W`/`S` require focus outside text inputs) |
| `A` / `D` | Pan left / right (requires focus outside text inputs) |
| `F` or `Ctrl+0` | Fit the full recording |
| Left-drag / Middle-drag | Pan horizontally (two-finger horizontal swipe also pans) |
| Scroll / `Ctrl+Scroll` | Scroll tracks or zoom per Settings; `Ctrl+Scroll` always zooms around the cursor |
| `Shift+Drag` | Measure a time range on the timeline |
| Double-click slice | Focus the viewport on that slice's range |
| `Ctrl+B` / `Ctrl+I` / `Ctrl+J` | Toggle sidebar labels / Inspector / bottom Analysis drawer (sidebar icons stay visible, Inspector overlays on narrow windows) |
| `Ctrl+Shift+P` | Open Command Palette (search commands, switch layouts, restore panels) |
| `Ctrl+C` | Copy the selected table row as tab-separated values |
| `Ctrl+Shift+C` | Copy debug context for the current selection |
| `Ctrl+Enter` | Open the unique linked capture for the current selection |

Drag panel tabs to re-dock them and drag splitters to resize. Timeline and Compare views save their layouts independently. To recover closed or misplaced panels, press `Ctrl+Shift+P` and run **Reset layout to default** (searchable in English even when the UI is in Chinese).

### Language, preferences, and external tool paths

The desktop app follows the system locale: Simplified Chinese locales (`zh-CN`, `zh-Hans`, `zh-SG`) load 简体中文, and unsupported locales fall back to English. You can override this under **Settings → Appearance → Language**. Capture markers, phases, queue names, file names, and vendor tool names stay in their original form.

Preferences save automatically—including theme, language, target FPS, time unit, mouse-wheel behavior, startup panel visibility, and recent files. Configuration files live under `echo-insights/` inside the first available directory:

- `$XDG_CONFIG_HOME/echo-insights` (when absolute and non-empty)
- `%APPDATA%\echo-insights` (Windows)
- `$HOME/.config/echo-insights`

`settings.json` stores preferences and recent files, `layouts.json` stores panel layouts, and `tools/` stores per-tool executable overrides.

Open **Settings → External tools** and expand a suite to see or copy its component paths. Use **Choose…** for an existing executable and **Reset** to clear a saved override. **Re-scan** refreshes local detection. **Check for updates** checks supported release sources on demand.

**Install** adds the suite for the current user. The arrow beside it offers **Install for all users**. Windows requests administrator approval for shared changes. Linux uses `pkexec`. If authorization fails, use **Copy admin command** to run the operation in a terminal, then **Re-scan**.

For tools distributed through other channels, choose **Get** to visit the official site, select an existing program or copy an available package manager command. **Copy install command** puts the command on the clipboard for you to review and run.

| Scope | Windows | Linux |
| --- | --- | --- |
| Current user | `%LOCALAPPDATA%\Echo Insights\tools` | `$XDG_DATA_HOME/echo-insights/tools` or `~/.local/share/echo-insights/tools` |
| All users | `%ProgramFiles%\Echo Insights\tools` | `/opt/echo-insights/tools` |

Use **Manage** to check for updates, open the install folder, reinstall or uninstall a suite. **Update** and **Repair** appear on the row when needed. Both scopes can coexist. Expand the row to see which version is in use.

**Use in terminal** defaults to off for each installation. Windows adds the suite folder to the corresponding user or machine PATH. Linux creates command links in `~/.local/bin` or `/usr/local/bin`. Open a new terminal after enabling it. Disabling it or uninstalling removes only entries owned by Echo Insights. Clearing the decode cache keeps installed tools.

Resolution follows this order.

1. [Environment variable](cli.md#environment-variables)
2. Saved executable path
3. Current-user installation, then all-users installation
4. Portable `bin/` beside the application, then the verified legacy Trace Processor cache
5. `PATH` and standard installation directories

Run `insights doctor` to inspect resolved paths and built-in reader support. See [available suites](tools.md#installing-external-tools) for platform coverage.

## Frame pacing and queue metrics

In the Inspector, click **Analyze frame pacing and queues**, then click any listed episode to jump straight to its worst frame. For scripted or headless analysis, see [`insights analyze`](cli.md#analyze).

- **Frame time and percentiles:** Displayed in milliseconds in the UI (JSON fields carry explicit unit suffixes such as `_ns`). Specify either `--fps` or `--budget-ms` in the CLI (default budget: 16.67 ms / 60 FPS). P50, P95, P99, and P99.9 use ceiling nearest-rank indexing. **1% low FPS** is the reciprocal of the mean duration of the slowest `ceil(n / 100)` frames.
- **Anomalous frames and episodes:** A frame is flagged if it exceeds the frame budget *or* exceeds `median + max(median / 2, 1 ms)`. Adjacent flagged frames in the same phase group into an episode: 5 or more consecutive frames are labeled `sustained`; 3 or more episodes spaced at nearly uniform intervals (within `max(1, interval / 10)`) are labeled `periodic`; 2–4 frames are `burst`; single frames are `isolated`. `--top` limits how many episodes are listed (sorted by worst frame duration).
- **Reference frames:** For each flagged episode, Echo picks a normal frame in the same phase within ±60 frames whose duration is closest to the median. The Inspector compares self time, inclusive time, call counts, counters, and resource create/destroy activity observed during that window.
- **GPU event coverage, gaps, and overlap:** Coverage is computed from the union of recorded intervals across GPU queues—it reflects observed GPU work, not hardware utilization (which requires device counters). A gap on a single track may still be covered by another queue; global gaps only count idle intervals of at least `100 μs` between the first and last recorded work. Queue overlap uses interval intersection, so concurrent queue durations cannot be summed directly.
- **Submission latency:** Computed only from explicit flow links. When a single submission fans out to multiple targets, Echo records the earliest non-negative latency. Engine `submit_id` flows start at the end of the CPU submit slice; other flow sources start at their recorded origin. The longest explicit sequential chain includes only recorded dependencies.

## Linking captures to external viewers

See [Getting Started](getting-started.md#optional-open-a-linked-capture-in-renderdoc) for screenshots of an end-to-end RenderDoc launch.

A workspace manifest (`insights.manifest.json`, `schema_version: 1`) pairs one primary timeline with any number of linked native captures using paths relative to the manifest directory. Setting `"primary": true` on the main timeline avoids ambiguity.

> **RenderDoc `.rdc` behavior:** Opening an `.rdc` file as the **primary** recording triggers local isolated RenderDoc replay with disk caching (see [Supported Formats and Tools](tools.md#format-capabilities-and-boundaries)). Linked `.rdc` attachments inside a manifest remain fast header-only scans and are never replayed automatically. Only replay or open trusted captures.

### Binding captures in the workbench

1. Put the timeline and native captures from the same run in one folder, drop the folder into Echo, and click **Save manifest** in the Inspector. Directory discovery scans only direct children and never overwrites an existing `insights.manifest.json`.
2. Select a frame on the frame strip or a pass slice on a GPU track. Expand **Other captures** in the Inspector and click **Bind frame…** or **Bind pass…**. For a trusted `.rdc`, optionally enter a verified RenderDoc event ID (1-based, scoped to that capture). Clicking **Save binding** replaces any previous binding on that attachment.
3. Press `Ctrl+Enter` to open a unique match, or pick from the Inspector when multiple candidates match. **RenderDoc · EID N** instructs `qrenderdoc` to verify the loaded file, confirm the action exists, and confirm selection before Echo reports success. Verify separately that the event actually corresponds to your chosen pass.
4. When no EID is bound, click the viewer button (e.g., **Open in RenderDoc**) to open the file and copy debug context. If EID confirmation times out or fails, use **Open & copy** for manual lookup, or press `Ctrl+Shift+C` to copy context without launching a viewer.

The same workflow is available from the terminal via [`insights bundle`](cli.md#bundle), [`insights bind`](cli.md#bind), and [`insights links`](cli.md#links).

### Association rules

- **Same-run bindings:** Match frame ID, pass ID, full marker path, and queue. When GPU work spans frames, engine-provided `frame_id` takes precedence. Marker path normalization strips only known outer wrappers.
- **Run identity and legacy captures:** Explicit EIDs are accepted when both the recording and binding share a `run_id`, or when both omit `run_id` (legacy captures). If a primary recording has a `run_id`, stale bindings from other runs retain only logical frame or checkpoint hints and must be rebound before EID navigation.
- **Clock correlation:** Time-based matching requires a shared `clock_id`, a primary `clock_origin_ns`, and `clock_error_ns` on both sides whose sum does not exceed `1 ms`. Relative timestamps from independent runs are never aligned directly.

## Comparing recordings

In Compare view (`Ctrl+2` or `insights gui BASE --compare HEAD`), **Base** sits on top and **Head** sits on the bottom. Click the recording title in the header bar to return to the comparison, replace either side, or swap Base and Head. Warm-up frames skipped per side equal `max(metadata.warmup_frames, --warmup-frames)`.

1. **Verify provenance first.** Check the target application, frame definition, capture mode, driver version, resolution, and scene seed in session details. Confirm missing fields outside Echo before interpreting deltas.
2. **Inspect matched paths.** **Regressions** matches markers by domain (`CPU`, `GPU`, `Other`) and full path, sorted descending by `Head − Base` on single-call **Mean** (positive values are slower; negative values are faster). Switch between **Mean**, **P50**, **P95**, and **P99**. Markers present on only one side are flagged as added or removed; percentages show `—` when Base is zero.
3. **Align representative calls.** Clicking a row focuses the call closest to the selected statistic on each side and aligns their start times to zero. **Linked** synchronizes pan, zoom, cursor, and range measurements. **Align slowest** aligns each recording to its own worst post-warm-up frame. Each side keeps independent files, frame numbers, and EIDs.
4. **Pin manual anchors.** Select a slice on each timeline and click **Set Base** / **Set Head** to lock a shared zero point across row switches. Click **Auto** to return to representative-call alignment.
5. **Compare a shared time window.** `Shift+Drag` to measure a range and click **Compare selection**. Echo compares only the equal-length span covered by both recordings; boundary-crossing calls are clipped for statistics while the Inspector still shows their full duration. Click **Full captures** to reset.

For scripted diffs and standalone HTML/Markdown/JSON reports, use [`insights compare`](cli.md#compare).

## Import formats and source filters

### Frame tables and Chrome Trace

- **CSV frame logs:** Map columns in a manifest using `columns.frame`, `duration`, `timestamp`, `unit`, and `counters` (see [pacing.manifest.json](../fixtures/pacing.manifest.json)). Auto-recognized frame-time headers include `MsBetweenPresents`, `FrameTime`, `FrameTimeMs`, `FrameMs`, `FrameTimeUs`, `FrameTimeNs`, `DisplayedTime`, and `fps`. Supported units are `ns`, `us`, `ms`, and `s`. When timestamps are absent, Echo accumulates frame durations sequentially.
- **JSON frame logs & custom event tables:** JSON frame tables accept either a top-level array of row objects or an object with a `frames` array and optional `insights` metadata. Custom event tables additionally require timestamp and name columns and support `columns.name`, `track`, and `domain`.
- **Chrome Trace JSON:** Uses microsecond `ts` and `dur` values. Supports `X` / `B`+`E` slices, `C` counters, flows (`s`/`t`/`f`), `Frame` / `insights.frame` events with `args.frame_id`, `args.domain` (`cpu`/`gpu`), `args.submit_id`, `args.pass_id`, `insights.checkpoint`, and `insights.resource`. See [Engine Integration](capture.md) for the complete schema.

### PresentMon and Perfetto

- **PresentMon:** Specify `columns.process` (process name or PID string) and `columns.swapchain` in the primary manifest asset (see [presentmon.manifest.json](../fixtures/presentmon.manifest.json)). PIDs and swapchain addresses change across runs. When unfiltered, Echo previews the stream with the most valid rows—which can be the desktop compositor—and emits a multi-stream warning. Filter to your target process and swapchain first, and interpret present intervals separately from display intervals.
- **Perfetto:** System traces often contain multiple applications sharing GPU or queue IDs. Set `columns.track_prefix` to a case-sensitive track-name prefix (see [vkcube.manifest.json](../fixtures/vkcube.manifest.json), which selects 6 tracks and 459 frames via `vkcube-render0-`). Filtering preserves the original time origin while excluding cross-scope flows and unattributed global counters. To reproduce both public manifests, run the sample script documented in [Validation and Reproduction](validation.md#public-captures).
