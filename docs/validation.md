# Validation and Reproduction

[Home](../README.md) · [Getting Started](getting-started.md) · [Workbench Guide](guide.md) · [CLI Reference](cli.md) · [Formats & Tools](tools.md)

The verification steps below were run on Linux / WSL using Cargo (and the optional Nix dev shell). Checked-in synthetic fixtures validate UI behavior, CLI output, and statistical definitions; public third-party traces and real vendor tools have separate scripts and explicit hardware boundaries.

## Local verification

See [development setup](../CONTRIBUTING.md#development-environment) for prerequisites.
Run [verify.py](../scripts/verify.py) from the repository root with Python 3.10+.
It uses the standard library and the active Rust toolchain.

```sh
python3 scripts/verify.py --dry-run
python3 scripts/verify.py
python3 scripts/verify.py --base main
python3 scripts/verify.py gui
python3 scripts/verify.py full
```

The default `auto` mode compares branch commits against the merge base with
local `main`, falling back to `origin/main`. It also includes staged, unstaged
and non-ignored untracked paths. A rename checks both locations. Multiple areas
combine their checks. `full` includes all other suites. Use `--base REF` for a
different branch or commit, or `--base HEAD` for local edits only. An empty
diff runs no checks. In a shallow checkout without a usable base, select a
suite directly. Explicit suites need no branch history.

| Suite | Selected for | Checks |
| --- | --- | --- |
| `infra` | Markdown, documentation images and verification scripts | Local doc links, skill metadata and verification tests in temporary Git repositories. No Rust build. |
| `cli` | CLI and report assets | Locale tests and headless CLI tests |
| `gui` | Desktop crate and themes | GUI with all features and locale tests on nightly |
| `data` | Fixtures, ingest, query, Tracy and RGP | Tests for all four crates and the headless CLI |
| `replay` | RenderDoc crate, replay checker and event location script | RDC and tools tests, headless build and driver-free replay protocol |
| `full` | Shared model, tools, Cargo manifests and lockfiles, CI, environment and unrecognized paths | Infrastructure, Clippy, workspace tests with all features, separate headless tests and replay check |

Locale changes select both `cli` and `gui`. The ingest RDC adapter selects
`data` and `replay`. Every Rust suite checks workspace formatting. The runner
prints the affected paths and commands. If a check fails, it stops and exits nonzero.
`--dry-run` only previews the selection. The replay executable placeholder is
resolved from Cargo's build output during execution.

CI runs `infra` in addition to its existing [Rust and dependency checks](../.github/workflows/ci.yml).
Local `full` uses `cargo test`. It does not switch toolchains, run the Windows
matrix, fetch public recordings, install viewers, launch a real replay or run
performance benchmarks. Cargo may fetch missing locked dependencies.

## Tutorial fixtures, UI, and i18n

```sh
cargo test --locked -p insights-i18n
cargo test --locked -p insights-cli --no-default-features
cargo test --locked -p insights-gui --all-features
```

- **CLI integration tests** ([cli.rs](../crates/insights-cli/tests/cli.rs)) verify English and Chinese output, JSON payloads, HTML locale attributes, and the tutorial reference numbers (13 measured frames with 3 over budget in `pacing.manifest.json`; GBuffer mean dropping from 9 ms to 5 ms in `base.json` vs. `head.json`).
- **Desktop tests** ([docking.rs](../crates/insights-gui/src/workspace/docking.rs), [docking_tests.rs](../crates/insights-gui/src/workspace/docking_tests.rs)) verify that switching languages preserves loaded sessions, English commands stay searchable in Chinese UI, and unbound or multi-candidate launches open the Inspector.
- **Translations** live in [en.json](../crates/insights-i18n/locales/en.json) and [zh-CN.json](../crates/insights-i18n/locales/zh-CN.json) via `rust-i18n`. `insights-i18n` tests validate key parity, placeholder matching, and call-site coverage across the workspace; offline HTML reports inject strings from the same source. Keep file paths, capture markers, and JSON keys untranslated.
- **Screenshots & benchmarks:** Tutorial screenshots were captured under Xvfb and Mesa `llvmpipe`, with offline HTML reports rendered in Chromium. Run query benchmarks with:
  ```sh
  cargo bench --locked -p insights-query --bench timeline
  ```

## Tracy and JFR on one time axis

The [tutorial](getting-started.md#inspect-the-same-frame-in-jfr) uses a synthetic JFR export and requires no JDK. These checks run from the repository root.

```sh
cargo test --locked -p insights-ingest tracy_and_jfr
cargo test --locked -p insights-ingest jfr
cargo test --locked -p insights-query --lib window::tests
cargo test --locked -p insights-gui --all-features source_tests
insights gui fixtures/tutorial/base.json --add-source fixtures/tutorial/runtime.jfr.json --offset-ns 0
```

Select **#71**. Its 18–38 ms window contains a 6 ms GC pause within a 9 ms collection, an execution sample at 19 ms and 3 ms of an 8 ms park. The tests check clipping, zero-duration samples, raw stack copying, clock metadata, signed offsets, reference lines, source removal, cancellation, retry and independent Compare state. A separate query test checks boundary warnings against every integer clock shift in small test windows. The manifest test writes a compressed Tracy file with the vendored Tracy writer and pairs it with a JSON export using known clock origins.

### Live capture check on Linux

A separate Java test loop emitted 50 Tracy frames and native zones through JNI while JDK 25 recorded the same process. A localhost Tracy v0.15.1 client and the vendored worker produced a binary `.tracy` file. The loop deliberately inserted sleeps in frames 5 and 42 and a timed park in frame 20. JDK `RecordingFile` independently supplied the exact wait times for comparison with the desktop import.

For each frame, we subtracted its Tracy start from a nearby `CLOCK_REALTIME` reading. Taking the middle offset left a maximum residual of 567 ns across the 50 readings. Both [test manifests](capture.md#calibrating-tracy-and-jfr-from-the-same-run) declared 250 µs of uncertainty. The desktop displayed **+284.188699 ms** for the start of the JFR timeline with **±500 µs** combined uncertainty. Each wait fell within its intended Tracy frame.

| Frame 20 observation | Result |
| --- | --- |
| Tracy frame duration | 76.730277 ms |
| Tracy `WaitForWork` zone | 72.224207 ms |
| JFR `ThreadPark` | 408.221944–480.320162 ms on the shared axis, lasting 72.098218 ms for a requested 72 ms |
| JFR execution samples | 4 of 4 at `FrameBridge.buildDraws`. Filtering a `buildDraws` search reduced 188 hits across the recording to these 4 in frame 20. |
| JFR caller search | Clicking `FrameBridge.draw` in the sampled stack found 5 events in the frame. The 4 samples and the timed park shared this caller. |

**Boundary check.** JDK `RecordingFile` placed one sample 7.314 µs after the start of frame 20 and a second 152.071 µs after its end. At ±500 µs, the Inspector reported one sample that could leave and one that could enter. The 72.098218 ms park remained in the frame throughout that uncertainty range.

Opening the two raw files and manually aligning the start of Tracy's enclosing `WaitForWork` zone with JFR's `ThreadPark` moved JFR to **+284.083035 ms**. The two starts were 105.664 µs apart on the measured clock. This approximate alignment gave **3** in-frame samples instead of **4**, as confirmed against the original JFR timestamps. Use a shared timestamped marker when precise boundary attribution matters.

![Tracy frame 20 and the JFR park on the same clock, with the event's local time, shared time and stack](images/tracy-jfr-frame.png)

This exercise verifies alignment on a controlled workload. Clock uncertainty depends on the recording setup. The live recordings and JNI test harness are local test artifacts. Production game captures, Windows and launching JDK Mission Control remain unverified.

In a separate lock contention test, JDKs 17, 21 and 25 recorded a render thread entering a monitor and waiting for a notification. With each matching JDK, `insights analyze` reported the same totals for monitor entry, monitor wait and sleep as `RecordingFile`, to the nanosecond. The corresponding raw and JSON imports gave identical JSON analyses. The JDK 25 Inspector showed the previous owner `Worker/41` for the 40.265 ms entry and the notifier `Submit/42` for the 30.515 ms wait.

In an isolated desktop configuration, importing without `jfr` left a viewer entry and a retry action. Setting the exporter path and retrying restored the tracks and removed the warning. A separate 73,400,695-byte export with 29,862 point samples and a trailing CPU counter verified that the importer reads past the 64 MiB subprocess capture limit. A second open reused the cached export.

## Public captures

Build the headless CLI (or full binary), download and hash-verify the 6 public trace samples, and run the ignored public-trace test suite:

```sh
cargo build --locked -p insights-cli --no-default-features
export PATH="$PWD/target/debug:$PATH"
scripts/check-captures.sh
insights analyze fixtures/presentmon.manifest.json --format json
insights analyze fixtures/vkcube.manifest.json --format json
```

[scripts/check-captures.sh](../scripts/check-captures.sh) caches the 6 files in `target/real-traces` and verifies every SHA-256 checksum. Default `cargo test` runs skip these network-dependent tests; [public_traces.rs](../crates/insights-query/tests/public_traces.rs) checks the following reference numbers:

| Input | Reference baseline | Verified output |
| --- | --- | --- |
| Perfetto GPU Render Stages | Filtered by `vkcube-render0-`, cross-checked against Trace Processor v60.0 `gpu_slice` and `track` tables | 6 tracks, 3,220 slices, 459 frames; sum `7,667,943,691 ns`, P95 `18,755,364 ns`, max `35,013,802 ns` |
| [PresentMon Gold](https://github.com/GameTechDev/PresentMon/tree/02aa0982242107ff8241bf05e814ffea397663be/Tests/Gold) (`test_case_0`, `v1`, `v2`) | PID `10792`, independent frame-time statistics per file | 18, 19, and 18 frames; P95 `16.8808`, `16.8808`, and `16.7508 ms` |
| [OpenRGP samples](https://github.com/FireBurn/OpenRGP/tree/HEAD/test/data) (`gfx12_decode`, `rdna2_vkcube`) | Device identity and first queue span (empty frame list preserved when no frame boundaries exist) | `GFX1201` `30,400 ns`, `NAVI22` `84,400 ns` (validates queue subset for these two files only) |

The unfiltered Perfetto trace contains two applications sharing queue IDs (auto-preview selects `vulkan_samples` with 1,604 frames while retaining other tracks); Trace Processor also notes 11 partially overlapping complete events dropped in the full file. The PresentMon sample contains 10 streams, where the largest stream is the desktop compositor. In both cases `compare` warns on multi-stream previews so users filter explicitly before drawing conclusions.

To recompute the `vkcube` frame statistics in Perfetto Trace Processor (nearest-rank P95 selects rank 437 of 459):

```sql
WITH frames AS (
  SELECT s.dur, ROW_NUMBER() OVER (ORDER BY s.dur) AS pos, COUNT(*) OVER () AS n
  FROM gpu_slice s JOIN track t ON s.track_id = t.id
  WHERE t.name = 'vkcube-render0-01-frame'
)
SELECT COUNT(*), SUM(dur),
       MAX(CASE WHEN pos = (95 * n + 99) / 100 THEN dur END) AS p95,
       MAX(dur)
FROM frames;
```

## Event navigation and linking

- **RenderDoc 1.47 (Linux, Xvfb, Mesa `llvmpipe`):** Captured a live `vkcube` `.rdc` with `renderdoccmd`, loaded it in `qrenderdoc`, and verified that the locate script confirmed action 11 while rejecting nonexistent IDs 2 and 1234567. Because that version can read back certain invalid selections, Echo checks `GetAction` before verifying `CurSelectedEvent` and `CurEvent`.
- **Illustrated walkthrough screenshots:** Used a second local `vkcube` `.rdc`, recorded frame 253 and action 11's `EventGPUDuration` as a single-event replay Chrome Trace (`capture_mode: replay`, `args.frame_id`), bound EID 11 manually, and confirmed `qrenderdoc` selected `vkCmdDraw(36, 1)` via both `Ctrl+Enter` and the Inspector button. Only the screenshots are checked in.
- **Paired comparison linking:** Verified Base/Head independent EID copying, viewport preservation, safe cancellation / zero-EID rejection when editing Base bindings, and `insights links --format json` verification without altering Head. These tests validate handoff mechanics rather than simultaneous multi-tool engine capture.
- **Protocol and manifest tests:** [scripts/check-replay.py](../scripts/check-replay.py) uses a driver-free RenderDoc API double to test replay cleanup, mismatched files, missing or mismatched actions, and unconfirmed selections. Manifest tests cover schema v1, primary/attachment separation, extension-field preservation, and cross-run guards.

## Full workspace checks and hardware boundaries

```sh
cargo fmt --all -- --check
cargo test --locked --workspace --all-targets --all-features
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
```

- **Unverified hardware and platform surfaces:** PIX and Nsight Systems SQLite ingestion use synthetic test databases. Viewer launch dispatch for PIX, Nsight, and Unreal Insights is covered by unit tests rather than live vendor UI checks. Windows desktop UI, live ETW collection, `WinPixEventRuntime` / `PixStorage.dll`, discrete-GPU RenderDoc replay, and NVIDIA/AMD native vendor GUIs still require validation on matching hardware.
