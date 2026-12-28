# Workbench Guide

[Home](../README.md) · [Getting Started](getting-started.md) · [CLI Reference](cli.md) · [Formats & Tools](tools.md) · [Engine Integration](capture.md) · [Validation](validation.md)

| What you want to do | Section |
| --- | --- |
| Open traces, navigate timelines, restore panels, configure paths | [Navigation, shortcuts, and settings](#navigation-shortcuts-and-settings) |
| Interpret frame-pacing spikes, queue coverage, gaps, and submit latency | [Frame pacing and queue metrics](#frame-pacing-and-queue-metrics) |
| Check JVM events during a Tracy frame or line up other same-run traces | [Multiple recordings from one run](#multiple-recordings-from-one-run) |
| Bind a frame or GPU pass to RenderDoc or another native viewer | [Linking captures to external viewers](#linking-captures-to-external-viewers) |
| Align two recordings, pin anchors, and compare a time window | [Comparing recordings](#comparing-recordings) |
| Configure CSV/JSON column mappings or filter PresentMon and Perfetto sources | [Import formats and source filters](#import-formats-and-source-filters) |

## Navigation, shortcuts, and settings

Use the **Open trace** menu in the title bar to browse for a file or select a recent recording. To go straight to the file picker, press `Ctrl+O` or click **Open trace…** on the welcome page.

Once a recording is open, click its name to expand **Recent files** or **Session details** in the same menu. On the timeline, the details reflect the active recording. In Compare, they show Base and Head side by side. Use `↑` and `↓` to move between items, `Home` and `End` to jump to the first or last item, and `→` and `←` to expand or collapse a section. Press `Enter` or `Space` to choose an item and `Esc` to close the menu.

Use **Compare** (`Ctrl+2`) to choose a second recording or return to a loaded pair. You can also drag a file or capture directory into the window. Dropping two recordings opens the comparison view directly.

### Keyboard and mouse shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` / `Ctrl+Shift+O` | Open a recording / open a comparison recording |
| `Ctrl+Alt+O` | Add one or more timelines from the same run |
| `Ctrl+1` / `Ctrl+2` | Switch to Timeline / Compare view |
| `Ctrl+,` | Open Settings |
| `Ctrl+F` | Search event names and JFR call stacks on the current page |
| `F3` / `Shift+F3` | Jump to the next / previous match, expanding folded sources as needed |
| `Esc` | Clear active search, range measurement, or selection |
| `W` / `S` or `Ctrl+=` / `Ctrl+-` | Zoom in / zoom out (`W`/`S` require focus outside text inputs) |
| `A` / `D` | Pan left / right (requires focus outside text inputs) |
| `F` or `Ctrl+0` | Fit the full recording or the combined extent of linked timelines |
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

The desktop app follows the system locale: Simplified Chinese locales (`zh-CN`, `zh-Hans`, `zh-SG`) load 简体中文, and unsupported locales fall back to English. You can override this under **Settings → General → Language**. Capture markers, phases, queue names, file names, and vendor tool names stay in their original form.

Preferences save automatically—including theme, language, target FPS, time unit, mouse-wheel behavior, startup panel visibility, and recent files. Configuration files live under `echo-insights/` inside the first available directory:

- `$XDG_CONFIG_HOME/echo-insights` (when absolute and non-empty)
- `%APPDATA%\echo-insights` (Windows)
- `$HOME/.config/echo-insights`

`settings.json` stores preferences and recent files, `layouts.json` stores panel layouts, and `tools/` stores per-tool executable overrides. **Open trace** and **Add timeline source** remember the last folder you picked.

Press `Ctrl+,` to open **General**. Use `←` and `→` while a tab has focus to switch between **General** and **External tools**. You can also search for **External tools** in the command palette. Switching tabs preserves your scroll position and any running downloads.

#### Storage

**General → Storage** has separate folders for **Decode cache** and **Tool installation**. Both the desktop and CLI read these locations from `storage.json`. Click a path to open it. Use the folder button to choose another location, or **…** to copy the full path or restore the default. **Clear cache** is in the decode cache menu.

If the current folder contains data, **Move** transfers it to the new location. **Keep in old folder** switches locations and leaves existing files in place. Select the old folder again to use them. Moving tools updates terminal entries owned by Echo Insights. It only affects installations for the current user. Shared installations and externally managed tools stay where they are.

#### External tools

Click a suite or press `Enter` or `Space` on its row to expand it. Hover over a filename or focus it with `Tab` to see the full path. Choose **Browse…** or **Change…** to select an executable. Use the reset icon to restore automatic detection. **Scan** refreshes local paths. Choose **Check for updates** to check all supported suites at once.

Choose **Install…**, select **Current user** or **All users**, then click **Install**. Press `Esc` to cancel the choice. Windows requests administrator approval for shared changes. Linux uses `pkexec`. If authorization fails, use **Copy admin command** to run the operation in a terminal, then click **Scan**.

For tools distributed through other channels, choose **Get** to visit the official site, select an existing program or copy an available package manager command. **Copy install command** puts the command on the clipboard for you to review and run.

| Scope | Windows default | Linux default |
| --- | --- | --- |
| Current user | `%LOCALAPPDATA%\Echo Insights\tools` | `$XDG_DATA_HOME/echo-insights/tools` or `~/.local/share/echo-insights/tools` |
| All users | `tools` beside the running `insights.exe` | `/opt/echo-insights/tools` |

Expand a suite to open its installation folder or to reinstall or uninstall a version managed by Echo Insights. **Update** and **Repair** keep the installation scope. If both scopes are installed, choose the version to change. Externally detected programs stay under your own management.

**Use in terminal** defaults to off for each installation. Windows adds the suite folder to the corresponding user or machine PATH. Linux creates command links in `~/.local/bin` or `/usr/local/bin`. Open a new terminal after enabling it. Disabling it or uninstalling removes only entries owned by Echo Insights. Clearing the decode cache keeps installed tools.

Resolution follows this order.

1. [Environment variable](cli.md#environment-variables)
2. Saved executable path
3. Current-user installation, then all-users installation
4. Portable `bin/` beside the application, then the verified legacy Trace Processor cache
5. `PATH` and standard installation directories

Run `insights doctor` to inspect resolved paths and built-in reader support. See [available suites](tools.md#installing-external-tools) for platform coverage.

## Frame pacing and queue metrics

The Inspector shows each GPU gap’s duration and start time relative to the recording. Click a gap to focus its range on the timeline.

In the Inspector, click **Analyze frame pacing and queues**, then click any listed episode to jump straight to its worst frame. For scripted or headless analysis, see [`insights analyze`](cli.md#analyze).

- **Frame time and percentiles:** Displayed in milliseconds in the UI (JSON fields carry explicit unit suffixes such as `_ns`). Specify either `--fps` or `--budget-ms` in the CLI (default budget: 16.67 ms / 60 FPS). P50, P95, P99, and P99.9 use ceiling nearest-rank indexing. **1% low FPS** is the reciprocal of the mean duration of the slowest `ceil(n / 100)` frames.
- **Anomalous frames and episodes:** A frame is flagged if it exceeds the frame budget *or* exceeds `median + max(median / 2, 1 ms)`. Adjacent flagged frames in the same phase group into an episode: 5 or more consecutive frames are labeled `sustained`; 3 or more episodes spaced at nearly uniform intervals (within `max(1, interval / 10)`) are labeled `periodic`; 2–4 frames are `burst`; single frames are `isolated`. `--top` limits how many episodes are listed (sorted by worst frame duration).
- **Reference frames:** For each flagged episode, Echo picks a normal frame in the same phase within ±60 frames whose duration is closest to the median. The Inspector compares self time, inclusive time, call counts, counters, and resource create/destroy activity observed during that window.
- **GPU event coverage, gaps, and overlap:** Coverage is computed from the union of recorded intervals across GPU queues—it reflects observed GPU work, not hardware utilization (which requires device counters). A gap on a single track may still be covered by another queue; global gaps only count idle intervals of at least `100 μs` between the first and last recorded work. Queue overlap uses interval intersection, so concurrent queue durations cannot be summed directly.
- **Submission latency:** Computed only from explicit flow links. When a single submission fans out to multiple targets, Echo records the earliest non-negative latency. Engine `submit_id` flows start at the end of the CPU submit slice; other flow sources start at their recorded origin. The longest explicit sequential chain includes only recorded dependencies.

## Multiple recordings from one run

Open the recording with the frame boundaries you want to investigate. Click **+**, choose **Add timeline source** in the session menu, or press `Ctrl+Alt+O` to add recordings. In a manifest, use **Add to timeline** on a supported attachment in the Inspector. This leaves the manifest unchanged. Linked RenderDoc captures stay header-only. Dropping two files together still opens Compare.

```sh
insights gui engine.tracy --add-source profile.jfr
```

### Check the clocks

Time zero is the start of the primary timeline. Each source keeps its own timestamps, frame numbers, tracks and linked captures. A source header shows how its start was placed on this axis.

| Header | How to interpret it |
| --- | --- |
| **Clock ±…** | Both recordings have the same nonempty `run_id` and `clock_id`, a `clock_origin_ns` for local timestamp zero, and an explicit `clock_error_ns`. The sum of the two error bounds is at most 1 ms. Check that the uncertainty is small enough for the event under investigation. |
| **Starts · uncalibrated** | The starts line up for browsing. There is insufficient evidence of a common clock. Raw Tracy and JFR recordings usually need a manual reference. |
| **Manual** | You supplied an offset or a pair of anchors. Reset the source to restore the automatic choice. |

For manual alignment, select a slice, frame or measured interval in the primary recording and click **Pin reference**. Select the same known instant in the other recording and click **Align here**. Each anchor uses the start of the selected event or range. A range mirrored from another source cannot serve as a second observation. Check another known instant near the slow frame if clock drift is possible. The mapping applies a constant offset.

A gold line marks the reference on every timeline. If aligning the second event would move it off screen, the timelines pan back to the reference at the current zoom. Click the reference time in the primary header to return there later. Clearing the pin keeps the offsets and the frame selection.

You can also click the offset, enter signed milliseconds with up to six decimal places, and press Enter. A value of `-2.5` places the added recording's start 2.5 ms before the primary. Positive values place it later. Sources and manual offsets last for the current session. To reproduce the alignment, pass [`--offset-ns -2500000`](cli.md#gui) with the added recording.

If you have measured clock origins and error bounds, open a separate [manifest for each source](capture.md#calibrating-tracy-and-jfr-from-the-same-run) and put these fields in each manifest's `metadata`. JFR supplies `unix_realtime` and the timestamp of its first imported event. Set a shared run ID and measured error bound for that recording. Supply a compatible origin for Tracy only if you can relate its local timestamp zero to the same clock. File creation times and similar marker names are insufficient.

### Inspect a slow frame

Click a slow frame in the Inspector, pick a frame on the strip or use `Shift+Drag`. **Events in selection** reports how much of the selected interval each recording covers. Each source is clipped independently. A short recording leaves blank margins in its own row. **Outside recording** means that the selected interval has no coverage in that source.

With calibrated clocks, an event close to a frame boundary can move into or out of the selection within the measured clock error. The Inspector and copied summary flag these spans and samples separately. Select one to check whether the warning applies to it. The totals and search results still use the displayed offset. The warning counts each candidate independently, excludes counter readings, and ignores changes to duration alone. Manual offsets have no measured error bound.

- Click a source title to switch Summary, Call Tree, Bottom-Up and the Inspector to its data. Expand or collapse individual rows with the chevron. Zoom, pan, cursor and measurement remain linked. Drag the track column divider to resize all source labels.
- Click an event under **Events in selection** to inspect its original interval and its overlap with the frame. The longest overlap excludes generic frame containers. JFR also identifies the longest GC pause, wait or lock, and I/O event. Overlap can include concurrent work or an unrelated thread. Check the thread and stack before attributing the slowdown.
- CPU and allocation samples are counted separately. Each top sample shows its count divided by the total of its type across threads. Click to see the first matching observation. Sample points contribute no elapsed time or calls to the timing tables.
- Click a method in the Inspector's JFR call stack to search for that caller in other samples and timed events. The search also includes event names. Each event counts once, even if the name and several stack frames match. The copy icon still copies the complete stack.
- To search just this frame, press `Ctrl+F` and click the funnel at the left of the search box. Echo finds overlapping events and samples in each source's local window, including samples at the start and excluding those at the end. Use `F3` or `Shift+F3` to step through the results while keeping the frame in view. The first `Esc` clears the search and leaves the frame selected.
- Expand **Counters** and move the cursor over the timeline to see the nearest visible observation for each counter. A dash means the cursor is outside that recording or the visible window has no reading. Moving the cursor away shows the visible peak.
- `Ctrl+Shift+C` includes the active source's local context, shared times, alignment and original frame selection. A frame number stays with the recording that supplied it.
- To share the whole selection, click the copy icon beside **Events in selection**. The summary lists each file's alignment, signed start offset, coverage and highlighted events. Durations show overlap with the selection. The nanosecond intervals show the full events on the shared axis.

Try the [illustrated example](getting-started.md#inspect-the-same-frame-in-jfr). To measure a change **between runs**, use [Compare](#comparing-recordings). Its Base/Head selections and anchors remain independent of the multi-source investigation.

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

In Compare view (`Ctrl+2` or `insights gui BASE --compare HEAD`), **Base** sits on top and **Head** sits on the bottom. Click a recording name in the Compare toolbar to replace it. Use the arrows between the names to swap Base and Head. Warm-up frames skipped per side equal `max(metadata.warmup_frames, --warmup-frames)`.

1. **Verify provenance first.** Open **Session details** to compare file names, formats, durations, and frame counts. JFR recordings show event and sample counts. Check your capture notes for the application, frame definition, capture mode, driver version, resolution, and scene seed before interpreting deltas.
2. **Inspect matched paths.** **Regressions** matches markers by domain (`CPU`, `GPU`, `Other`) and full path, sorted descending by `Head − Base` on single-call **Mean** (positive values are slower; negative values are faster). Switch between **Mean**, **P50**, **P95**, and **P99**. Markers present on only one side are flagged as added or removed; percentages show `—` when Base is zero.
3. **Align representative calls.** Clicking a row focuses the call closest to the selected statistic on each side and aligns their start times to zero. **Linked** synchronizes pan, zoom, cursor, and range measurements. Choose **Align slowest frames** from the alignment menu to align each recording to its own worst post-warm-up frame. Each side keeps independent files, frame numbers, and EIDs.
4. **Pin manual anchors.** Select a slice on each timeline. In the alignment menu, choose **Set Base anchor** and **Set Head anchor** to lock a shared zero point across row switches. A gold line marks the first anchor while you select the second. Once locked, click the pin in the Compare toolbar to return to the anchors. Each side keeps its zoom and measurement even when unlinked. Choose **Restore auto alignment** to return to representative-call alignment.
5. **Compare a shared time window.** `Shift+Drag` to measure a range and click **Compare selection**. Echo compares only the equal-length span covered by both recordings; boundary-crossing calls are clipped for statistics while the Inspector still shows their full duration. Click **Full captures** to reset.
6. **Search the comparison window.** Once you apply **Compare selection**, `Ctrl+F` offers a funnel to search each side's equal-length window. Compare and the timeline workspace share the search text. Each page keeps its own time range and filter setting.
7. **Inspect a JFR hit.** The Inspector shows the active side's event times, annotations and recorded stack. Click a caller to search both recordings for that method. Sample points can be inspected and copied independently of the regression table.

For comparison results in Markdown or JSON, use [`insights compare`](cli.md#compare).

## Import formats and source filters

### Frame tables and Chrome Trace

- **CSV frame logs:** Map columns in a manifest using `columns.frame`, `duration`, `timestamp`, `unit`, and `counters` (see [pacing.manifest.json](../fixtures/pacing.manifest.json)). Auto-recognized frame-time headers include `MsBetweenPresents`, `FrameTime`, `FrameTimeMs`, `FrameMs`, `FrameTimeUs`, `FrameTimeNs`, `DisplayedTime`, and `fps`. Supported units are `ns`, `us`, `ms`, and `s`. When timestamps are absent, Echo accumulates frame durations sequentially.
- **JSON frame logs & custom event tables:** JSON frame tables accept either a top-level array of row objects or an object with a `frames` array and optional `insights` metadata. Custom event tables additionally require timestamp and name columns and support `columns.name`, `track`, and `domain`.
- **Chrome Trace JSON:** Uses microsecond `ts` and `dur` values. Supports `X` / `B`+`E` slices, `C` counters, flows (`s`/`t`/`f`), `Frame` / `insights.frame` events with `args.frame_id`, `args.domain` (`cpu`/`gpu`), `args.submit_id`, `args.pass_id`, `insights.checkpoint`, and `insights.resource`. See [Engine Integration](capture.md) for the complete schema.

### PresentMon and Perfetto

- **PresentMon:** Specify `columns.process` (process name or PID string) and `columns.swapchain` in the primary manifest asset (see [presentmon.manifest.json](../fixtures/presentmon.manifest.json)). PIDs and swapchain addresses change across runs. When unfiltered, Echo previews the stream with the most valid rows—which can be the desktop compositor—and emits a multi-stream warning. Filter to your target process and swapchain first, and interpret present intervals separately from display intervals.
- **Perfetto:** System traces often contain multiple applications sharing GPU or queue IDs. Set `columns.track_prefix` to a case-sensitive track-name prefix (see [vkcube.manifest.json](../fixtures/vkcube.manifest.json), which selects 6 tracks and 459 frames via `vkcube-render0-`). Filtering preserves the original time origin while excluding cross-scope flows and unattributed global counters. To reproduce both public manifests, run the sample script documented in [Validation and Reproduction](validation.md#public-captures).
