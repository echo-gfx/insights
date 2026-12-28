# Getting Started: From a Frame Spike to a GPU Pass

[Home](../README.md) · [简体中文](getting-started.zh-CN.md) · [Workbench Guide](guide.md) · [CLI Reference](cli.md)

This walkthrough covers a full investigation loop using two independent synthetic examples checked into the repository:

1. A **frame log** (`fixtures/pacing.manifest.json`) to find *when* frame pacing breaks down.
2. A **pair of Chrome Traces** (`fixtures/tutorial/base.json` and `head.json`) to pinpoint *which* GPU pass changed and verify the fix.

Steps 1–5 run offline with no vendor profiler installed. At the end, an [optional section](#optional-open-a-linked-capture-in-renderdoc) shows how to bind and jump into your own RenderDoc capture.

## 1. Build, open the frame log, and set preferences

Build the desktop app from the repository root in a graphical session (requires Rust nightly, a C/C++20 compiler, and desktop dev libraries on Linux) and open the frame-pacing example:

```sh
cargo build --locked -p insights-cli
export PATH="$PWD/target/debug:$PATH"
insights gui fixtures/pacing.manifest.json
```

*Using Nix on Linux?* Enter `nix develop --no-write-lock-file` before running Cargo.

> **Headless machine?** Build the CLI only with `cargo build --locked -p insights-cli --no-default-features` (works on stable Rust 1.89+), keep the same `PATH`, and follow the CLI commands in each step below. If `insights gui` reports an unrecognized subcommand later, rerun the default build above.

Press `Ctrl+,` to open **Settings**. Set **Language** to **English** and **Target FPS** to **60**. Both changes take effect immediately and persist across restarts. Press `Ctrl+1` to return to the timeline.

![The Settings page with English and 60 FPS selected](images/settings.en.png)

## 2. Find the three periodic spikes

Press `F` to fit the entire recording. In the **Inspector** on the right (press `Ctrl+I` if it is hidden), click **Analyze frame pacing and queues**.

![The Inspector lists frames 112, 108 and 104 in order of decreasing duration](images/pacing.en.png)

The frame strip shows **14 frames**. Frame 100 (32 ms) is marked as warm-up by the manifest, leaving **13 measured frames**. At 60 FPS the frame budget is 16.67 ms, and frames **104**, **108**, and **112** exceed it—spaced cleanly four frames apart.

Click **#112 · 28.50 ms** to focus the worst measured frame. The Inspector automatically compares it against a nearby normal frame (**#109**):

| Metric | Frame 109 | Frame 112 | Change |
| --- | ---: | ---: | ---: |
| Frame time | 12.00 ms | 28.50 ms | +16.50 ms |
| DrawCalls | 91 | 209 | +118 |
| GpuClock | 1700 MHz | 1280 MHz | −420 MHz |

Draw count jumped while GPU clock dropped—both are strong leads, though a frame log alone cannot prove which one caused the spike.

Notice that the timeline displays zero event tracks and an empty marker table: [pacing.manifest.json](../fixtures/pacing.manifest.json) wraps [frames.csv](../fixtures/frames.csv) with column mappings, units, and a warm-up count, and frame logs contain per-frame metrics rather than pass slices. See [Import formats and source filters](guide.md#import-formats-and-source-filters) for manifest configuration details.

You can run the same analysis from the terminal (either after closing the desktop window or in a second shell with the same `PATH`):

```sh
insights analyze fixtures/pacing.manifest.json --fps 60
```

## 3. Select a specific GPU pass

Switch to [base.json](../fixtures/tutorial/base.json) via `Ctrl+O` or from the terminal. This is a separate 3-frame Chrome Trace example unrelated to frame 112 above.

```sh
insights gui fixtures/tutorial/base.json
```

Press `F` to fit the trace, then click the middle **GBuffer (10.00 ms)** slice on the GPU track. You can also press `Ctrl+F`, search for `GBuffer`, and step through matches with `F3`.

![The selected GBuffer call took 10 ms on Graphics Queue in frame 71](images/pass.en.png)

The Inspector reports **10.00 ms** for **This instance**, and **3 calls** averaging **9.00 ms** in the marker summary. Press `Ctrl+Shift+C` to copy the debug context for that exact call—confirm that it includes frame **71**, `Graphics Queue`, `GBuffer`, and pass ID **2**.

### Inspect the same frame in JFR

The [synthetic JFR export](../fixtures/tutorial/runtime.jfr.json) shares time zero with `base.json`. Open both with an explicit zero offset. This example runs without a JDK.

```sh
insights gui fixtures/tutorial/base.json --add-source fixtures/tutorial/runtime.jfr.json --offset-ns 0
```

1. Click **#71** in the Inspector's slowest frames list. Both timelines highlight the same **20 ms** window, from 18 to 38 ms. You can also measure any window with `Shift+Drag`.
2. Under **Events in selection**, click the **GC pause**. It covers **6 ms** of the **9 ms** collection cycle. Adding those durations would count the pause twice.
3. Click **Thread park**. The event runs from 35 to 43 ms. The Inspector shows **8 ms** in full and **3 ms** inside this frame. Summary, Call Tree and Bottom-Up follow the active recording and use the clipped duration.
4. Click **demo.Renderer.buildDraws** to see the stack sampled at 19 ms. The sample has no measured duration. The copy icon copies the stack, and `Ctrl+Shift+C` copies the selection with the original frame number and axis times.
5. Click the copy icon beside **Events in selection** to copy the evidence from both files. Check that the park spans 35–43 ms and overlaps the selected frame by only 3 ms.
6. Press `Ctrl+F` and search for `buildDraws`. Click the funnel at the left of the search box to narrow the four matches to the two in frame 71. Press `Enter` to visit the primary call at 18 ms and `F3` to visit the JFR sample at 19 ms. Both jumps keep the frame in view.
7. Click **demo.Scene.render** in the call stack to search for the caller. The same sample matches through its stack, and the frame filter stays on. Press `Esc` once to clear the search and again to clear the selection.

![Frame 71 on the shared axis with a JFR GC pause, thread park and sampled stack](images/sources.en.png)

For real recordings from the same run, open `engine.tracy`, then use **+** or `Ctrl+Alt+O` to add `profile.jfr`. A raw `.jfr` requires the [JDK exporter](tools.md#jdk-flight-recorder). **Starts · uncalibrated** means the clocks still need a common reference. Select a known event in Tracy, click **Pin reference**, select the same instant in JFR and click **Align here**.

The gold line marks the reference on both timelines. Click the reference time in the Tracy header to return to it without changing the zoom. Clearing the pin keeps the offset. You can also click the offset in milliseconds and enter a signed value. Positive values move JFR later. Check the [clock requirements](guide.md#multiple-recordings-from-one-run) before drawing conclusions. Overlap alone cannot establish the cause of a hitch.

The Inspector flags spans and samples that could cross the selection boundary within the clock error. Select a hit to check whether it is affected. In a [live capture](validation.md#live-capture-check-on-linux), a sample just 7.314 µs inside the frame fell outside it when aligned to an approximate reference.

## 4. Compare before and after

From the open `base.json` window, press `Ctrl+Shift+O` and choose [head.json](../fixtures/tutorial/head.json)—or launch the pair directly from the terminal:

```sh
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

In **Regressions** at the bottom, leave **Mean** selected and click **GPU / GBuffer** (if the table is compact, type `GBuffer` into **Filter paths…**).

![Paired timelines with representative GBuffer calls aligned on frames 72 and 92](images/compare.en.png)

| Check | Base (`base.json`) | Head (`head.json`) |
| --- | ---: | ---: |
| GBuffer calls | 3 | 3 |
| Mean time per call | 9 ms | 5 ms |
| Representative frame | 72 | 92 |
| Mean frame time | 19 ms | 15 ms |

Call count stayed identical while mean duration dropped by **4 ms per call**. Clicking a regression row selects the call closest to the chosen statistic on each side and aligns their start times, which is why the two panes focus frames 72 and 92 respectively. Switch the metric selector to **P95** to verify 10 ms vs. 6 ms.

To keep these two calls aligned while inspecting other rows, click **Set Base** and **Set Head**. Click the pin in the Compare toolbar to return to the gold reference lines. **Auto** resumes alignment by representative call. The reference in your multi-source workspace stays unchanged.

> With only three frames per recording, this sample is meant for learning the workflow; collect a larger sample before drawing hardware conclusions.

Run the equivalent comparison in the CLI (see [CLI Reference](cli.md#compare) for all options):

```sh
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --domain gpu
```

## 5. Export standalone HTML reports

Generate self-contained reports that teammates can open offline in any browser:

```sh
insights analyze fixtures/pacing.manifest.json --format html -o target/pacing.html
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --format html -o target/comparison.html
```

Open `target/pacing.html`. Warm-up frames are already excluded from the chart; click the rightmost orange bar to expand the counter evidence for frame 112. Open `target/comparison.html` to review the GBuffer diff. Review metadata, marker names, and any embedded capture thumbnails before sharing reports externally.

![Standalone report with three orange peaks and counter changes for frame 112](images/report.en.png)

Append `--lang zh-CN` for Chinese CLI output and HTML reports, or use `--format json` for scripts. See the [CLI Reference](cli.md) for all flags and output formats.

## Optional: Open a linked capture in RenderDoc

This section uses your own trusted `.rdc` capture. The screenshots below were taken with RenderDoc 1.47 on Linux using a real `vkcube` capture paired with a single-draw replay timeline; the checked-in `base.json` and `head.json` do not include an `.rdc` file.

> **Direct `.rdc` replay:** You can also open a standalone `.rdc` file directly in Echo Insights. When a local RenderDoc replay backend (headless Python `renderdoc` or installed `qrenderdoc`) is available, Echo replays the capture in an isolated subprocess, extracts the pass/draw tree, GPU durations, counters, and exact EIDs, and caches the result locally—allowing immediate `Ctrl+Enter` jump-to-EID without manual binding. Without a replay backend, or when an `.rdc` is attached inside a manifest, Echo reads only the file header and thumbnail. Only replay trusted captures.

### First-time binding

1. Open **Settings → External tools** (`Ctrl+,`) and verify that **RenderDoc** is detected. If not, click **Choose…** and select `qrenderdoc` (or `qrenderdoc.exe`), then click **Re-scan**. (`renderdoccmd` is the capture CLI; inspecting captures requires the GUI executable.)
2. Place the timeline and `.rdc` capture from the same run in one directory, drag the **folder** into Echo Insights, and click **Save manifest** in the Inspector (or open an existing manifest).
3. Select a frame on the frame strip or a specific pass on a GPU track, then press `Ctrl+Enter`. If no binding exists yet, the Inspector expands the available captures—click **Bind frame…** or **Bind pass…** on the matching file.
4. To jump directly to a draw or pass, verify its EID in RenderDoc's Event Browser, enter it in **Optional RenderDoc EID**, and click **Save binding**. Leave the field blank if you are unsure. In the example below, frame **253** and event **11** belong to `cube.rdc` and are not interchangeable.

### Opening a bound capture

Select the bound call again and press `Ctrl+Enter` (or click **RenderDoc · EID 11** in the Inspector). When multiple files match, pick the desired file in the Inspector. In comparison view, `Ctrl+Enter` acts on the currently active side.

![Echo shows the original cube.rdc file, the EID button and confirmation in the status bar](images/launch.en.png)

RenderDoc opens the original `.rdc` file. Verify the selected draw (`vkCmdDraw(36, 1)`) in the Event Browser and the output in the Texture Viewer. Echo displays **RenderDoc selected EID 11** only after RenderDoc confirms both the loaded file and the selected event.

![RenderDoc launched from Echo with vkCmdDraw at EID 11 selected and the cube visible](images/renderdoc.png)

- **No EID bound:** Click **Open in RenderDoc** to open the file and copy debug context. If event selection cannot be confirmed, use **Open & copy** to navigate manually.
- **Other viewers:** Tracy, RGP, PIX, Nsight Systems, Nsight Graphics, and Unreal Insights open their native files and copy debug context. Timing exports (CSV, SQLite) stay inside Echo. See [Supported Formats and Tools](tools.md#opening-native-viewers).
- **Troubleshooting:** Check the file, tool, and platform status messages in the Inspector, or run `insights links DIR --format json` to verify file paths, frame numbers, and candidate counts. Changing your timeline selection never reuses an unrelated EID.

## Next steps

- Learn all shortcuts, statistical definitions, and comparison controls in the [Workbench Guide](guide.md).
- Explore every subcommand and flag in the [CLI Reference](cli.md).
- Check format capabilities and viewer setup in [Supported Formats and Tools](tools.md), or emit custom engine traces with [Engine Integration](capture.md).
