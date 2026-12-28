# Echo Insights architecture

[Contributing](../CONTRIBUTING.md) · [Product boundaries](PLAN.md) · [Validation](validation.md)

## Follow one recording

Start at [the CLI entry point](../crates/insights-cli/src/main.rs). The `insights`
binary handles commands and, with the default `gui` feature, launches the desktop
workbench. The CLI and desktop both consume the same session model and queries.

```text
Recording, folder or manifest
  -> insights-ingest opens the primary recording and resolves attachments
  -> SessionBundle contains a TraceSession, assets and manifest context
  -> insights-query computes statistics, comparisons or visible time ranges
  -> insights-cli renders a report or insights-gui updates the workspace
```

Each arrow describes data flow. In the [Cargo workspace](../Cargo.toml),
`insights-query` depends on `insights-model` and uses `insights-ingest` only
as a dev dependency. Keep decoding and file I/O out of query code. The desktop
crate is optional in `insights-cli`. A shared change must still build without it.

To see which crates directly consume a shared contract, use Cargo's reverse
dependency view. Substitute the crate you plan to change for `insights-model`.

```sh
cargo tree --locked --workspace --invert insights-model --edges normal --depth 1
```

## Find the owner

| Area | Start here | First check |
| --- | --- | --- |
| Session representation | [insights-model](../crates/insights-model/src/lib.rs) owns tracks, lanes, slices, counters, frames, metadata and interned strings. | `cargo test --locked -p insights-model`, then `full` for consumers |
| File and stream selection | [insights-ingest](../crates/insights-ingest/src/lib.rs) dispatches native readers, tabular data, traces and [vendor exports](../crates/insights-ingest/src/vendor_cli.rs). | `data`, including invalid and ambiguous inputs |
| Manifests and handoff | [Manifest assembly and saves](../crates/insights-ingest/src/manifest.rs) and [binding resolution](../crates/insights-ingest/src/binding.rs) associate files with a selection. | `data` and the [CLI persistence tests](../crates/insights-cli/tests/cli.rs) |
| Native readers | [insights-tracy](../crates/insights-tracy/) and [insights-rgp](../crates/insights-rgp/) own Rust adapters, C++ bridges and build scripts. | `data`, using the readers' sample writers |
| RenderDoc | [insights-rdc](../crates/insights-rdc/src/lib.rs) scans headers and converts [worker](../crates/insights-rdc/src/worker.py) results to sessions. | `replay` and [backend tests](../crates/insights-rdc/tests/replay_backends.rs) |
| Tool integration | [insights-tools](../crates/insights-tools/src/lib.rs) owns discovery, verified installs, subprocesses and cache utilities. | `replay` for event location, `full` for shared tools |
| Derived metrics | [insights-query](../crates/insights-query/src/lib.rs) owns frame evidence, marker aggregation, queue coverage, comparisons and viewport level of detail. | `data` and [query regressions](../crates/insights-query/src/tests.rs) |
| CLI and offline reports | [insights-cli](../crates/insights-cli/src/) owns arguments, output protection, Markdown, JSON and [offline HTML assets](../crates/insights-cli/assets/). | `cli` with [tutorial data](../fixtures/tutorial/) |
| Desktop | [insights-gui](../crates/insights-gui/src/) owns GPUI actions, panels, loading, selection state and themes. | `gui` and [interaction tests](../crates/insights-gui/src/workspace/docking_tests.rs) |
| Translation | [insights-i18n](../crates/insights-i18n/src/lib.rs) checks both [catalogs](../crates/insights-i18n/locales/), placeholders and call sites including report JavaScript. | `cli` and `gui` |

Suite names above are arguments to [the verification script](validation.md#local-verification).
For a new crate or a changed dependency boundary, update this map and the
[selection tests](../scripts/test_verify.py) together.

## Changes that cross boundaries

**Import and correlation.** Read the [capture contract](capture.md) before
adding fields. Keep the primary timeline separate from attachments. Preserve
run identity, clock metadata, and uncertainty. Use explicit IDs or calibrated
clocks for associations and leave ambiguous candidates for the user. Round-trip
unknown manifest fields when saving a binding. [Report output](../crates/insights-cli/src/output.rs)
checks the manifest, primary and linked inputs for file aliases before publishing.

**Statistics and display.** Keep nanoseconds in the model. For a metric change,
check [frame evidence](../crates/insights-query/src/analysis.rs) and the
[comparison population](../crates/insights-query/src/comparison.rs) before editing
presentation. Test warm-up exclusion and multiple streams. Preserve the meaning
of marker paths and machine-readable fields when localizing output.

**Desktop state.** [Loading](../crates/insights-gui/src/workspace/load.rs) owns
one in-flight load per slot. Superseding it cancels outstanding work. The
[comparison state](../crates/insights-gui/src/workspace/pair.rs) coordinates
relative time windows while keeping the two recordings independent. Test a
real input sequence through `TestAppContext`, including stale completion or
selection changes when relevant. The `synthetic` generator and GPUI test support
come from development features.

**Native execution.** A primary trusted RenderDoc capture can replay through
Python or qrenderdoc, with a diagnostic header-only fallback when unavailable.
Cancelling the worker stops the load without creating a fallback session.
Linked captures stay header-only.
[Event navigation](../crates/insights-tools/assets/locate.py) verifies the
selected action separately. Reuse [process isolation](../crates/insights-tools/src/process.rs)
and [cache helpers](../crates/insights-tools/src/cache.rs) for external conversions.
Keep FFI ownership, size checks and lifetimes at each bridge. Apply any native
build fixes to temporary copies as described in [vendored components](../third_party/README.md).
