# From a frame spike to a GPU pass

[Home](../README.md) · [简体中文](getting-started.zh-CN.md)

Use the checked-in examples to find a periodic spike, identify a specific GPU call and verify a change. The frame log and the pair of traces are **independent synthetic examples**. Only the optional [viewer step](#open-the-capture-for-the-selected-frame-or-pass) needs your own capture and a graphics debugger.

## 1. Open the sample and choose a language

These commands were tested in a Linux graphical session. Start in the repository root and run the last three commands inside the [Nix development shell](../flake.nix).

```sh
nix develop --no-write-lock-file
cargo build --locked -p insights-cli
export PATH="$PWD/target/debug:$PATH"
insights gui fixtures/pacing.manifest.json
```

Press `Ctrl+,`. Set **Language** to English and **Target FPS** to 60. Language changes apply immediately and persist across restarts. Press `Ctrl+1` to return to the timeline.

![The Settings page with English and 60 FPS selected](images/settings.en.png)

> For a headless machine, build with `cargo build --locked -p insights-cli --no-default-features` and follow the command-line examples below. If `gui` is missing after a headless build, rerun the default build above.

## 2. Find the three spikes

Press `F` to fit the whole recording. In the Inspector, click **Analyze frame pacing and queues**. Press `Ctrl+I` if the Inspector is hidden.

![The Inspector lists frames 112, 108 and 104 in order of decreasing duration](images/pacing.en.png)

The strip contains 14 frames. Frame 100 took 32 ms and was marked as warm-up. That leaves **13 measured frames**. At 60 FPS the budget is about 16.67 ms. Frames 104, 108 and 112 exceed the budget, exactly four frames apart.

Click **#112 · 28.50 ms** to focus the worst measured frame. The Inspector uses frame 109 as a nearby reference.

| Metric | Frame 109 | Frame 112 | Change |
| --- | ---: | ---: | ---: |
| Frame time | 12.00 ms | 28.50 ms | +16.50 ms |
| DrawCalls | 91 | 209 | +118 |
| GpuClock | 1700 MHz | 1280 MHz | −420 MHz |

Draw count and clock speed both changed. These are clues worth investigating. The frame log alone cannot establish the cause.

The hand-written [pacing.manifest.json](../fixtures/pacing.manifest.json) maps columns in [frames.csv](../fixtures/frames.csv) to frame numbers, durations and counters. It also sets the units and warm-up count. The CSV has no pass events, so the track count is zero and the marker table is empty.

Close the desktop window to reuse the terminal, or run the following commands in another shell with the same `PATH`.

```sh
insights analyze fixtures/pacing.manifest.json --fps 60
```

## 3. Select a specific call

Open [base.json](../fixtures/tutorial/base.json) with `Ctrl+O` or launch it from the terminal. This separate example contains three frames of Chrome Trace events.

```sh
insights gui fixtures/tutorial/base.json
```

Press `F` and click the middle **GBuffer (10.00 ms)** slice on the GPU track. You can also search for `GBuffer` with `Ctrl+F` and move between matches with `F3`.

![The selected GBuffer call took 10 ms on Graphics Queue in frame 71](images/pass.en.png)

**This instance** took 10 ms. The summary shows three calls averaging 9 ms. Press `Ctrl+Shift+C` to copy the selected call's debug context. Look for frame **71**, `Graphics Queue`, `GBuffer` and pass ID **2**.

## Open the capture for the selected frame or pass

This optional step requires your own trusted capture. To keep using the included examples, skip to [the comparison](#4-compare-the-recordings). These screenshots use RenderDoc 1.47 on Linux and a real `vkcube` capture. The timeline contains a draw duration measured during replay of that same file.

1. Open **Settings → External tools** and check for RenderDoc. Choose the `qrenderdoc` executable if necessary. The `renderdoccmd` collector has a different role.
2. Put the trace and original capture from the same run in one folder. Open the folder and click **Save manifest**, or open an existing manifest.
3. Click a frame on the strip or a specific pass on the GPU track. Press `Ctrl+Enter`. If a binding is needed, the Inspector reveals the available captures. Use **Bind frame…** or **Bind pass…** on the correct file.
4. Optionally enter a RenderDoc EID verified in the Event Browser, then click **Save binding**. Here, frame 253 contains event 11. Use the values from your own recording.

Select the same call and press **Ctrl+Enter** or click **RenderDoc · EID 11**. When several files match, choose one in the Inspector. In a comparison, the shortcut applies to the active side.

![Echo shows the original cube.rdc file, the EID button and confirmation in the status bar](images/launch.en.png)

Check the Event Browser and Texture Viewer. Echo reports a selected event only after RenderDoc confirms the file and selection.

![RenderDoc launched from Echo with vkCmdDraw at EID 11 selected and the cube visible](images/renderdoc.png)

Without an EID, **Open in RenderDoc** opens the original file and copies the context. If event selection cannot be verified, use **Open & copy** for manual lookup. Tracy, RGP, PIX, Nsight and Unreal viewers also use file opening and context copying. Timing exports such as CSV and SQLite stay in Echo.

## 4. Compare the recordings

Press `Ctrl+Shift+O` and select [head.json](../fixtures/tutorial/head.json), or launch the pair directly.

```sh
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

Leave **Mean** selected and click **GPU / GBuffer** in **Regressions**. Use **Filter paths…** if the row is outside the visible area.

![Paired timelines with representative GBuffer calls aligned on frames 72 and 92](images/compare.en.png)

| Check | Base | Head |
| --- | ---: | ---: |
| GBuffer calls | 3 | 3 |
| Mean time per call | 9 ms | 5 ms |
| Representative frame | 72 | 92 |
| Mean frame time | 19 ms | 15 ms |

The same number of calls took **4 ms less per call**. Each timeline selects the call closest to its own mean, so the frame numbers differ. Switch to **P95** to see 10 ms and 6 ms. With just three frames on each side, these numbers are useful for learning the controls. Collect a larger sample before drawing conclusions about real hardware.

```sh
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --domain gpu
```

## 5. Share an offline report

```sh
insights analyze fixtures/pacing.manifest.json --format html -o target/pacing.html
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --format html -o target/comparison.html
```

Open `target/pacing.html` in a browser. The plot excludes warm-up. Click the rightmost orange bar to expand the evidence for frame 112. The other file contains the GBuffer comparison. Review metadata, marker names and embedded capture thumbnails before sharing.

![Standalone report with three orange peaks and counter changes for frame 112](images/report.en.png)

For Chinese CLI results and HTML reports, append `--lang zh-CN`. For scripts, use `--format json`. Data fields and original marker names are independent of the display language.
