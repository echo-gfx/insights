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
| Two recordings | Run `insights compare BASE HEAD --domain gpu` or `insights report HEAD --base BASE -o comparison.html`. |

Run `insights doctor` to check installed viewers and readers. A verified RenderDoc event can be selected in qrenderdoc. For other viewers, click **Open in** followed by the viewer name to launch it and copy the selection for manual lookup. A manifest never launches programs on import. Only replay trusted captures or run trusted collection recipes.

## Build options

- Build the portable CLI with `cargo build --locked -p insights-cli --no-default-features`. The [CI workflow](.github/workflows/ci.yml) lists desktop packages for Ubuntu and tests headless builds on Linux and Windows.
- Add `--features tracy,rgp,sqlite` as needed for the pinned Tracy reader, experimental RGP queue timing, Nsight Systems SQLite and PIX Timing exports. The native readers require a C/C++ toolchain.
- To record from an engine, see the [C API](crates/insights-sdk/include/insights.h), [C++ example](crates/insights-sdk/examples/engine.cpp) and [marker adapters](crates/insights-sdk/include/insights_markers.hpp).

Further reading in Chinese includes the [workbench reference](docs/guide.zh-CN.md), [tool support](docs/tools.zh-CN.md), [collection and engine integration](docs/capture.zh-CN.md), [validation](docs/validation.zh-CN.md) and [project scope](PLAN.md).

## License

Echo Insights is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. [Vendored components](third_party/README.md) retain their upstream licenses.
