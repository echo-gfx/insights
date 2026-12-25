# Echo Insights

[简体中文](README.zh-CN.md) · [Getting started with screenshots](docs/getting-started.md) · [Open a linked capture](docs/getting-started.md#open-the-capture-for-the-selected-frame-or-pass) · [中文图文教程](docs/getting-started.zh-CN.md)

Echo Insights is a local graphics debugging workbench for rendering and engine developers. Find a slow frame, select a GPU pass, open the associated capture in a graphics debugger, then compare the next recording with the original.

![Echo Insights comparing the same GBuffer pass across two recordings](docs/images/compare.en.png)

## Try it with the included traces

From the repository root on Linux, enter the [Nix development shell](flake.nix) and build the desktop app. A graphical session is required for the UI. The examples use synthetic data and run without a vendor profiler.

```sh
nix develop --no-write-lock-file
cargo build --locked -p insights-cli
export PATH="$PWD/target/debug:$PATH"
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

Click **GBuffer** in **Regressions**. The two timelines align at the start of representative calls. The Inspector shows three calls per recording and a drop from **9 ms to 5 ms** per call. The [walkthrough](docs/getting-started.md) also covers frame spikes, copying debug context and sharing an offline report.

The desktop follows the system language. Use **Settings → Language** (`Ctrl+,`) to select English or 简体中文. Human-readable CLI results default to English. Pass `--lang zh-CN` or `--lang system` to change them. Try `insights --lang zh-CN --help` for Chinese command descriptions. JSON fields, marker paths and event IDs stay the same.

## Work with your captures

| What you have | Where to start |
| --- | --- |
| Frame logs from PresentMon, MangoHud or an engine | Run `insights analyze PATH --fps 60` to find excursions and compare nearby counters. |
| A Perfetto or Chrome trace | Open `insights gui PATH`, search with `Ctrl+F` and select a slice. `Ctrl+Shift+C` copies the debug context. |
| A trace and a graphics capture | Open the folder, save its manifest and bind an attachment to a frame or pass. `Ctrl+Enter` opens a unique linked target. |
| Two recordings | Run `insights compare BASE HEAD --domain gpu` or `insights compare BASE HEAD --format html -o comparison.html`. |

Run `insights doctor` to check installed viewers, readers, and RenderDoc replay backends. Opening a primary `.rdc` directly replays it through local RenderDoc (preferring headless Python `renderdoc` and falling back to installed `qrenderdoc`) with local disk caching, so any selected pass or draw can jump straight to its EID in `qrenderdoc` via `Ctrl+Enter`. Linked `.rdc` assets inside a manifest remain fast header-only scans. Only replay trusted captures.

## Build options

- Build the portable CLI with `cargo build --locked -p insights-cli --no-default-features`. The [CI workflow](.github/workflows/ci.yml) lists desktop packages for Ubuntu and tests headless builds on Linux and Windows.
- Built-in readers include Perfetto, Chrome Trace, frame logs, timing CSV, pinned Tracy (0.9.0–0.11.1), AMD RGP queue timings, Nsight Systems SQLite, PIX Timing SQLite and RenderDoc `.rdc` (replayed locally with disk caching, falling back to header + thumbnail). Building requires a C/C++20 toolchain for the native readers.
- To emit correlated frames, passes and submits from a custom engine, follow the [Chrome Trace JSON extension convention](docs/capture.zh-CN.md).

Further reading in Chinese includes the [workbench reference](docs/guide.zh-CN.md), [tool support](docs/tools.zh-CN.md), [collection and engine integration](docs/capture.zh-CN.md), [validation](docs/validation.zh-CN.md) and [project scope](docs/PLAN.md).

## License

Echo Insights is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. [Vendored components](third_party/README.md) retain their upstream licenses.
