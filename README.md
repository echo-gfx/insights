# Echo Insights

[简体中文](README.zh-CN.md) · [Getting Started](docs/getting-started.md) · [Workbench Guide](docs/guide.md) · [CLI Reference](docs/cli.md) · [Formats & Tools](docs/tools.md)

Echo Insights is a local graphics debugging workbench for rendering and engine developers. Spot a slow frame, isolate the GPU pass behind it, jump into your native graphics debugger with full context, and verify the fix by comparing two recordings side by side.

![Echo Insights comparing the same GBuffer pass across two recordings](docs/images/compare.en.png)

## Quick start

Build the desktop app and launch the included synthetic comparison. No vendor profiler is required.

> **Prerequisites:** The desktop UI requires **Rust nightly**, a **C/C++20 compiler** (for the native Tracy and RGP readers), and desktop development libraries on Linux (listed in [`.github/actions/setup-linux-deps`](.github/actions/setup-linux-deps/action.yml)). For CLI-only usage on Linux or Windows, see [Build options](#build-options).

```sh
cargo build --locked -p insights-cli
export PATH="$PWD/target/debug:$PATH"
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

Click **GBuffer** in **Regressions**. Both timelines align to the start of each recording's representative call, and the Inspector shows three calls per recording dropping from **9 ms to 5 ms** on average. Follow the [illustrated walkthrough](docs/getting-started.md) to trace frame-pacing spikes, copy debug context, and link a real RenderDoc capture.

To investigate a slow frame across **recordings from the same run**, open the frame timeline and add the other recording with `Ctrl+Alt+O`. Try the [JFR walkthrough](docs/getting-started.md#inspect-the-same-frame-in-jfr) without a JDK. Select frame **#71** to see a 6 ms GC pause, a sampled stack and a thread park that overlaps the frame for 3 ms.

```sh
insights gui fixtures/tutorial/base.json --add-source fixtures/tutorial/runtime.jfr.json --offset-ns 0
```

*Using Nix on Linux?* Enter the reproducible [development shell](flake.nix) before running Cargo:

```sh
nix develop --no-write-lock-file
```

### Language and automation

The desktop app follows your system language and supports English and 简体中文 under **Settings → General → Language** (`Ctrl+,`). For automation, `analyze`, `compare`, `doctor` and `replay` write JSON to stdout or to `-o FILE`.

## Start from your own data

| What you have | Where to start |
| --- | --- |
| Live Tracy and JVM JFR | Choose **Start capture** beside a local Java process on **Home** to collect JFR and its discovered Tracy stream together. You can also run `insights gui --tracy 127.0.0.1:8086 --jfr-pid PID`. The Tracy target must enable `TRACY_ON_DEMAND`, and JFR attach requires local JDK 17+. |
| Frame logs (PresentMon, MangoHud, or engine CSV/JSON) | Open the log and click **Analyze frame pacing and queues** in the Inspector to compare spikes with nearby normal frames. |
| Tracy and JFR from one run | Run `insights gui engine.tracy --add-source profile.jfr`. [Align a known instant](docs/guide.md#multiple-recordings-from-one-run) if the clock is uncalibrated, then select a slow frame. |
| A JVM Flight Recording (`.jfr`) | Open `insights gui PATH` with the JDK `jfr` command available to inspect GC, waits, locks, I/O, CPU-load counters, and sampled stacks alongside timeline evidence. |
| A Perfetto, Chrome Trace, Tracy, RGP, or SQLite timeline | Open `insights gui PATH`, search with `Ctrl+F`, select a slice, and press `Ctrl+Shift+C` to copy its debug context. |
| A timeline alongside a native capture (`.rdc`, `.rgp`, `.tracy`, etc.) | Open the folder, click **Save manifest**, and bind the capture to a frame or pass. Press `Ctrl+Enter` to open a unique match. |
| Before and after recordings | Open Base, then press `Ctrl+Shift+O` to select Head. |

The workbench can also launch a target while connecting to Tracy. It attaches JFR to a launched JVM by default. Add `--no-jfr` for a native target:

```sh
insights gui --tracy 127.0.0.1:8086 --launch ./game --target-arg=--profile --no-jfr
```

Live sources appear in the same workbench. When their clocks cannot be calibrated reliably, pin the same event in both timelines and align them. Stop capture from the toolbar.

Run `insights doctor` to inspect built-in readers, detected viewers, and RenderDoc replay backends. Opening an `.rdc` file directly replays it locally in an isolated subprocess (preferring headless Python `renderdoc` and falling back to `qrenderdoc`) and caches the extracted pass timings, counters, and EIDs on disk so any selected call jumps straight to its EID in `qrenderdoc` via `Ctrl+Enter`. Linked `.rdc` files inside a manifest remain fast header-only scans. Only replay or open trusted captures.

## Build options

- **Windows x64 installer:** Install [NSIS 3](https://nsis.sourceforge.io/Download) in its default location or put `makensis.exe` on `PATH`. From PowerShell, run
  ```powershell
  .\scripts\build-windows-installer.ps1
  ```
  This builds the desktop app and `target\release\setup.exe`. Setup requires administrator privileges and installs for all users under `%ProgramFiles%\Echo Insights` by default. Launch from Start and uninstall from Windows Settings.
- **Headless CLI (Linux & Windows, stable Rust 1.89+):**
  ```sh
  cargo build --locked -p insights-cli --no-default-features
  ```
- **Built-in readers:** Perfetto (via Google `trace_processor_shell` + SQLite cache), Chrome Trace, CSV/JSON frame logs and timing exports, JFR (`jfr print --json` + cache), Windows PresentMon `.etl` (via PresentMon CLI + cache), Tracy (0.11.0–0.15.1 native + transparent `tracy-csvexport` fallback), AMD RGP queue timings, Nsight Systems SQLite (`.nsys-rep` via `nsys`), optional Nsight Graphics `.ngfx-gputrace` (via isolated `ngfx-trace`), PIX Timing & GPU Captures (isolated `PixStorage.dll` / `pixtool`), and RenderDoc `.rdc` (local replay with disk caching, falling back to header + thumbnail). A C/C++20 toolchain is required to compile the native readers. See the [CI workflow](.github/workflows/ci.yml) for tested Linux and Windows configurations.

## Documentation

- [Getting Started](docs/getting-started.md) ([简体中文](docs/getting-started.zh-CN.md)) — Step-by-step illustrated walkthrough using checked-in examples, plus optional RenderDoc linking
- [Workbench Guide](docs/guide.md) — Shortcuts, layout management, frame-pacing metrics, capture manifests, comparison workflows, and import filters
- [CLI Reference](docs/cli.md) — Desktop launch options, JSON commands and environment variables
- [Supported Formats and Tools](docs/tools.md) — Format capabilities, external viewer integration, and design trade-offs
- [Engine Integration and RenderDoc Event Queries](docs/capture.md) — Custom engine Chrome Trace JSON schema and headless `insights replay`
- [Validation and Reproduction](docs/validation.md) — Automated test suites, public trace reference numbers, and platform coverage
- [Product Scope and Boundaries](docs/PLAN.md) — Project focus and acceptance criteria

## License

Echo Insights is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. [Vendored third-party components](third_party/README.md) retain their upstream licenses.
