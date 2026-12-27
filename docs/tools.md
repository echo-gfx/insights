# Supported Formats and Tools

[Home](../README.md) · [Getting Started](getting-started.md) · [Workbench Guide](guide.md) · [CLI Reference](cli.md) · [Engine Integration](capture.md) · [Validation](validation.md)

Start with the evidence you need, then choose the matching input format and viewer. Echo Insights focuses on **Vulkan** and **D3D12** workflows on **Windows** and **Linux**.

| Role | First question to answer | Shortest path |
| --- | --- | --- |
| Game developer | Where are the hitches, periodic spikes, or pacing drops? | PresentMon, MangoHud, or engine CSV → `insights analyze` → standalone HTML report |
| JVM game developer | Which waits, GC pauses or stacks overlap the slow frame? | Open the frame trace and [add JFR on the same axis](guide.md#multiple-recordings-from-one-run) |
| Rendering developer | Did a specific pass get slower, or did its call count grow? | Perfetto, Chrome Trace, Tracy, or `.rdc` replay → Compare → bind frame/pass → RenderDoc, PIX, Nsight, or RGP |
| Engine developer | How do we disambiguate identically named passes across timelines and captures? | [Chrome Trace JSON extension](capture.md) → stable frame IDs, queues, pass IDs → bind call → share manifest |

## Installing external tools

The [external tools settings](guide.md#language-preferences-and-external-tool-paths) show one row per supported suite. Downloads use HTTPS and verify the archive size and SHA-256 before replacing the complete suite. Perfetto, Tracy and PresentMon use stable GitHub releases with published digests. RenderDoc and Radeon Developer Tool Suite use versions and digests bundled with Echo Insights.

| Suite | Windows direct install | Linux direct install | Components and other sources |
| --- | --- | --- | --- |
| Perfetto | x64 | x64, ARM64 | Trace Processor and system tracing |
| Tracy | x64, ARM64 | x64 | Profiler, capture and CSV export. The Linux viewer uses AppImage. |
| RenderDoc | x64 | x64 | GUI and CLI. Choose a Python interpreter with RenderDoc bindings separately. |
| Radeon Developer Tool Suite | x64 | x64 | Radeon GPU Profiler and Radeon Developer Panel |
| PresentMon | x64 | — | Command-line capture |
| MangoHud | — | — | Linux distribution packages or official releases |
| Nsight Systems | — | — | NVIDIA downloads or a supported distribution package for the viewer and `nsys` |
| Nsight Graphics | — | — | NVIDIA downloads and optional `ngfx-trace` path |
| PIX | — | — | Windows winget or Microsoft downloads for PIX and `pixtool` |
| Unreal Insights | — | — | Unreal Engine installation or manual executable path |
| JDK Flight Recorder CLI | — | — | Use the `jfr` executable from the JDK to import binary recordings. |
| JDK Mission Control | — | — | Choose the separate `jmc` executable to open the original recording. |

## Opening native viewers

Bind a linked capture to a frame or pass in the Inspector, then select that item and press `Ctrl+Enter` to open a unique match. If no binding exists yet, the Inspector expands available captures; when several match, choose the one you want. In Compare view, `Ctrl+Enter` acts on the active side.

| Native file extension | Launched viewer | Environment variable |
| --- | --- | --- |
| `.rdc` | RenderDoc (`qrenderdoc`) | `INSIGHTS_QRENDERDOC` |
| `.tracy` | Tracy Profiler | `INSIGHTS_TRACY` |
| `.rgp` | Radeon GPU Profiler | `INSIGHTS_RGP` |
| `.nsys-rep` | Nsight Systems | `INSIGHTS_NSYS_UI` |
| `.ngfx-capture`, `.ngfx-gputrace`, `.ngfx-bincap` | Nsight Graphics | `INSIGHTS_NGFX` |
| `.wpix`, `.pix3` | PIX (Windows only) | `INSIGHTS_PIX` |
| `.utrace` | Unreal Insights | `INSIGHTS_UNREAL` |
| `.jfr` | JDK Mission Control | `INSIGHTS_JMC` |

Run `insights doctor` to inspect detection results. Override paths in **Settings → External tools** or via the environment variables above (environment variables take precedence). Detection only confirms that an executable exists at that path.

- **RenderDoc EID navigation:** When a trusted `.rdc` has a valid EID (from direct replay or manual binding), `Ctrl+Enter` and **RenderDoc · EID N** verify the loaded file, action, and selection inside `qrenderdoc` before reporting success. Dismiss any first-run prompt in RenderDoc if one appears; if confirmation does not arrive within 30 seconds, Echo leaves RenderDoc open and reports selection as unconfirmed.
- **Other viewers and unbound captures:** Click the viewer button (e.g., **Open in Tracy**) to open the original file and copy frame, queue, marker path, and time range to the clipboard. If EID navigation fails, click **Open & copy** to navigate manually, or press `Ctrl+Shift+C` to copy context only.
- **Timing exports stay in Echo:** CSV, SQLite, Tracy, and RGP timing data open directly inside Echo Insights. Only open or replay trusted files.

## Format capabilities and boundaries

| Tool / Format | Built-in support | Scope and boundaries |
| --- | --- | --- |
| **Perfetto** | Delegates `.pftrace`, `.pftrace.gz`, `.perfetto-trace`, `.pb` to Google's official `trace_processor_shell` (`-e` SQLite export + fingerprint cache); supports `columns.track_prefix` app filtering | Full official Trace Processor schema (cross-thread slices, GPU render stages, DRM/Vulkan events, counters, flows, and clocks). SHA-256 verified on-demand download via `insights doctor --download-trace-processor` or GUI prompt. |
| **Chrome Trace & custom engine JSON** | Streaming JSON and `.gz` reader for complete (`X`), begin/end (`B`/`E`), counter (`C`), flow, checkpoint, and resource events | Stable interchange format for engines without a dedicated plugin; carries explicit frame IDs, queues, pass IDs, and submit IDs via the [extension schema](capture.md). |
| **[PresentMon](https://github.com/GameTechDev/PresentMon/blob/main/README-ConsoleApplication.md)** | CSV reader with `process` and `swapchain` filtering; transparent `.etl` conversion via Intel PresentMon CLI (`--etl_file`) + cache | Separates streams by process and swapchain and warns on multi-stream previews. `.etl` files fall back to viewer-only when PresentMon (`INSIGHTS_PRESENTMON`) is not installed. Interpret present intervals, display intervals, and GPU busy time separately. |
| **[MangoHud](https://github.com/flightlessmango/MangoHud/blob/master/data/MangoHud.conf)** | Reads frame logs and hardware sensor columns | Sparse sampling is diagnostic only; set `log_interval=0` when capturing per-frame logs. |
| **Tracy** | Vendored v0.15.1 `TracyWorker` (native `.tracy` 0.11.0–0.15.1), transparent `tracy-csvexport` (`-u`/`-g`) cached fallback for other versions, official CSV import, and Tracy viewer bridge | Native binary compatibility covers 0.11.0–0.15.1 directly; captures from newer/older Tracy versions transparently fall back to an installed [`tracy-csvexport`](https://github.com/wolfpld/tracy/tree/master/csvexport) (`INSIGHTS_TRACY_EXPORT`) with disk caching. |
| **RenderDoc** | Direct primary `.rdc` local replay (Python `renderdoc` preferred, `qrenderdoc` fallback) with disk cache extracting full action/pass tree, `EventGPUDuration`, cross-vendor counters, and EIDs; header + thumbnail fallback when replay is unavailable or linked as an attachment; `qrenderdoc` EID navigation | Replayed timings are sequential per-EID durations and do not represent hardware queue overlap. Pipeline state, resources, and shaders stay in RenderDoc. |
| **[Nsight Systems](https://docs.nvidia.com/nsight-systems/AnalysisGuide/)** | Read-only SQLite reader for NVTX, Vulkan, and D3D12 API/GPU workloads, transparent `.nsys-rep` conversion via `nsys export --type=sqlite` + cache, plus viewer bridge | Falls back to viewer-only when `nsys` is not installed. Cannot reconstruct full scheduling if tables or correlation keys are absent. |
| **[PIX on Windows](https://devblogs.microsoft.com/pix/querying-the-pix-timing-capture-file-format/)** | Read-only Timing Capture SQLite reader, subprocess-isolated `PixStorage.dll` (`INSIGHTS_PIX_STORAGE`) with cache, transparent GPU Capture conversion via `pixtool` + cache, and PIX viewer bridge | Targets D3D12 on Windows. Native vendor DLLs run inside a child subprocess for crash isolation; GPU Captures fall back to viewer-only when `pixtool` is unavailable. |
| **AMD RGP** | Vendored `libamdrdf` reader for validated PAL RDF chunks (`AsicInfo`, `ApiInfo`, `ClockCalibration`, `QueueInfo`, `QueueEvent`, `StringTable`, `UserMarkerHist`) and selected legacy RADV captures, plus RGP viewer bridge | Command-buffer-granularity timings enriched with PAL user debug markers when present. Events lacking exact timestamps remain hints; shader-level SQTT inspection stays in RGP. |
| **Unreal Insights** | Imports Timing Events CSV (`TimerName`, `StartTime`, `Duration`, `ThreadName`); transparent `.utrace` export via headless `UnrealInsights` + cache | Falls back to viewer-only when `UnrealInsights` (`INSIGHTS_UNREAL`) is not installed. |
| **[JDK Flight Recorder](#jdk-flight-recorder)** | Imports `.jfr` using the JDK `jfr` exporter and a local JSON cache. Reads `.jfr.json` and `.jfr.json.gz` directly. | Preserves Unix-realtime origin. Uses separate tracks for point samples. Frame boundaries come from a companion timeline. |
| **Nsight Graphics** | Recognizes `.ngfx-bincap`, `.ngfx-gputrace`, and `.ngfx-capture`, launches the viewer, and copies debug context; optional subprocess-isolated `.ngfx-gputrace` timeline decoding via `ngfx-trace` (`INSIGHTS_NGFX_TRACE`) + cache | Falls back cleanly to viewer-only when `ngfx-trace` is not installed; automated GUI event selection is not verified on NVIDIA hardware. |

## JDK Flight Recorder

For a binary `.jfr`, Echo runs the JDK's `jfr print --json --stack-depth 8 --events …` command. Echo looks for `jfr` on `PATH`, then in `JAVA_HOME/bin` when `JAVA_HOME` is absolute. To choose a specific JDK, set `INSIGHTS_JFR` to the executable or select it in **Settings → External tools**. Run `insights doctor` to check which executable Echo found.

Echo streams the export to disk and parses one event at a time. Successfully decoded exports are cached under `jfr` in the decode cache, configurable with `INSIGHTS_JFR_CACHE_DIR`. Allow space for the expanded JSON. See [CLI storage options](cli.md#replay-exporters-and-storage) for timeouts and cache paths.

When the exporter is missing, click **Configure JFR import** in the Inspector to choose the JDK's `jfr` executable. Return to the timeline and click **Retry JFR import**. The separate viewer action opens the raw file in JDK Mission Control (`INSIGHTS_JMC`). For a machine without a JDK, export elsewhere and open the resulting `.jfr.json` file or its gzipped `.jfr.json.gz` equivalent.

```sh
jfr print --json --stack-depth 8 profile.jfr > profile.jfr.json
insights gui engine.tracy --add-source profile.jfr.json
```

The reader accepts the official `recording.events` envelope and selects these events when present in the recording.

| JFR events (all under `jdk.`) | Timeline representation |
| --- | --- |
| `GarbageCollection`, `GCPhasePause` | Collection cycles and individual pauses, with GC ID, cause, total and longest pause when available. A pause can lie inside a cycle. |
| `ThreadPark`, `ThreadSleep`, `JavaMonitorEnter`, `JavaMonitorWait` | Intervals with available thread and class details. The Inspector shows the requested sleep or timeout separately from elapsed time. It includes the previous monitor owner or the notifying thread when recorded. |
| `SocketRead`, `SocketWrite`, `FileRead`, `FileWrite` | I/O intervals with available byte counts and paths. |
| `ExecutionSample`, `NativeMethodSample`, `ObjectAllocationSample` | CPU and allocation points with available stacks. Counts describe observed samples. The allocation weight stays in the event annotations. |
| `CPULoad` | JVM user CPU, JVM system CPU and total machine CPU. The timeline displays percentages and the CLI reports the original fractions. |

A recording with only CPU load data opens with the counters expanded. If the export contains none of the supported events, check the recording settings and any event filter used during export. The other sources in the workspace remain open.

Thread labels use the Java name and ID when present, with OS values as a fallback. Use the separate **OS thread ID** field to check a thread against a native recording. `insights analyze` distinguishes parking, sleeping, monitor entry and monitor wait in `scheduling.waits_ns`. These totals can include waits on multiple threads at the same time.

The local origin is the earliest retained timestamp. The import preserves that origin in `clock_origin_ns` and sets `clock_id` to `unix_realtime`. A raw JFR file alone supplies neither a shared run ID nor a measured clock error. Follow [the alignment guide](guide.md#check-the-clocks) before using event overlap as evidence. Use the original file in JDK Mission Control for events outside this set.

## Integrating other engines and tools

| Source | Recommended path | What to verify |
| --- | --- | --- |
| Mesa Perfetto / `u_trace`, VulkanProfiler | Try the Perfetto GPU Render Stage or Chrome Trace JSON readers | Verify tracks, units, slice nesting, and frame boundaries on a sample from your project; no blanket guarantee across every driver version. |
| Unity, Godot | Export per-frame timings, draw counts, and memory as CSV or JSON with manifest column mapping | Preserve timing source and units. For pass-level attribution, also emit an event timeline (Chrome Trace, Tracy, or Perfetto). |
| Bevy, wgpu, custom engines | Emit the [Chrome Trace JSON extension](capture.md), or record with Tracy / Perfetto | Include scene seed, stable frame IDs, pass paths, and submit correlation IDs. |

## Deferred scope and trade-offs

- **Rebuilding a full graphics debugger:** Pixel history, shader stepping, pipeline/descriptor inspection, wave occupancy, and ISA analysis stay in native debuggers. Cross-vendor low-level counters are rarely equivalent one-to-one.
- **Reverse-engineering every proprietary container:** Raw ETL, `.nsys-rep`, `.utrace`, PIX GPU Captures, and full SQTT are high-maintenance formats. Echo prefers official timing exports and leaves unavailable fields explicitly empty.
- **Redundant frame loggers and overlays:** Compatible frame tables from FRAPS, OCAT, FrameView, and CapFrameX work via CSV column mapping; dedicated MSI Afterburner / RTSS integration is deferred unless it adds evidence existing sources cannot explain.
- **Additional CPU/compute profilers:** Dedicated parsers for Intel GPA, VTune, Superluminal, Optick, Nsight Compute, and ROCm Profiler are lower priority than graphics frame regressions.
- **Specialized diagnostic workflows:** RMV memory allocation traces, GPUView / WPA system scheduling, GFXReconstruct API replay, and Aftermath / RGD crash dumps can be attached to manifests as generic files, without custom parsing or automated navigation.
- **Mobile, console, and remote capture services:** Dedicated mobile/battery workflows, Metal/Xcode, proprietary console SDKs, and remote capture orchestration are out of scope (exported standard formats still import normally).
- **Automated hardware-bottleneck verdicts:** Without direct hardware evidence, counter deltas and name heuristics provide investigative leads only. Event coverage is never presented as hardware utilization.

## Verification summary

Public Perfetto GPU stages, two real RADV RGP files, and three PresentMon Gold CSV revisions are verified via reproducible scripts; Linux testing also covers Tracy 0.11.1, MangoHud 0.8.4, and RenderDoc 1.47 on software Vulkan. Windows desktop UI, ETW, PIX, NVIDIA vendor tools, and discrete-GPU RenderDoc replay still require validation on matching hardware. See [Validation and Reproduction](validation.md) for exact commands and numbers.
