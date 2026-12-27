# Product Scope and Boundaries

[Home](../README.md) · [Getting Started](getting-started.md) · [Workbench Guide](guide.md) · [CLI Reference](cli.md) · [Formats & Tools](tools.md) · [Validation](validation.md)

Echo Insights is a local graphics debugging workbench for rendering and engine developers, centered on a single frame or GPU pass on a timeline. Target platforms are **Windows** and **Linux**, prioritizing **Vulkan** and **D3D12**.

## Core debugging workflow

1. **Detect:** Spot frame-pacing spikes or slow runs in a frame log or timeline and pick a worst frame in the Inspector.
2. **Isolate** the frame across timeline tracks, the call tree, submission flows and GPU queues. [Add recordings from the same run](guide.md#multiple-recordings-from-one-run) to check JVM pauses, waits and sampled stacks within the frame. Echo shows the available evidence and leaves root-cause judgment to the developer.
3. **Inspect:** Jump from the active selection into the linked native capture—navigating directly to a verified EID when available, or handing off the file along with frame, queue, and marker context.
4. **Verify:** Compare Base and Head recordings side by side, keeping selection, viewport, linked files, and EIDs independent on each side.
5. **Share:** Hand off findings as a local workspace manifest or a standalone offline HTML report.

## Architectural boundaries

| Layer | Responsibility |
| --- | --- |
| **IR & Query** | Compact slice representation, on-demand aggregation, range selection, frame-pacing statistics, and domain/path regression diffs. |
| **Ingest & Association** | Primary timeline ingestion, manifest attachment tracking, run-identity and clock validation, and ambiguous-candidate reporting. |
| **Desktop & Tool Bridge** | Timeline and Compare share clock translation, navigation, search and debug context. Timeline clips the selection to each recording independently. Compare computes Base/Head differences over matching windows. External tools are grouped by role. |
| **CLI** | Single-recording analysis, before/after comparison, manifest bundling/binding, RenderDoc event queries, and standalone HTML/Markdown/JSON output. |

**Explicitly outside Echo Insights:**

- **Low-level graphics debugging** (pipeline state, descriptors, resources, shader stepping, wave occupancy, ISA) remains in native vendor tools.
- **Performance gating and fleet analytics** (pass/fail budgets, repeated benchmark runs, historical trend tracking, automated bisection) belong in the project's CI and test harness.
- **Speculative cross-file linking** is avoided—Echo preserves issue-level file bundles and correlates sources only when backed by explicit IDs or calibrated clocks.

## Integration acceptance criteria

- **Clear value:** Every new tool or format must either eliminate manual lookup during triage or supply evidence unavailable from existing readers. Prefer official exports and native viewers over duplicating proprietary decoders.
- **Fast handoff:** Opening a uniquely matched viewer from an already-selected pass takes at most two actions. Ambiguous matches require explicit selection, missing tools report actionable reasons, and returning to Echo preserves the active viewport and selection.
- **Honest verification:** Viewer launch and automated event navigation are validated separately. Capabilities not verified on target hardware or OS versions must document their boundaries explicitly.
- **Safe `.rdc` handling:** Opening a primary `.rdc` replays it locally in an isolated subprocess (preferring headless Python `renderdoc` and falling back to `qrenderdoc`) with disk caching; `.rdc` files linked inside a manifest stay header-only. Replay and viewer launches are strictly for trusted captures.
