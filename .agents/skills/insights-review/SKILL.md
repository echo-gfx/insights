---
name: insights-review
description: Review an Echo Insights diff or handoff for regressions in capture integrity, time analysis, desktop behavior, CLI compatibility, native integrations and test coverage.
---

# Review a change

Keep the review read-only unless the user asks for fixes. Establish the base and
scope from the request or [task plan](../../../docs/plans/). Read branch changes
with `git diff BASE...HEAD`, then inspect staged, unstaged and untracked files
separately. Distinguish pre-existing edits from the proposed change.

Follow the affected data path in the [architecture guide](../../../docs/architecture.md).
Use the relevant checks below, alongside the [project rules](../../../AGENTS.md#review-guidelines).

- **Input and persistence** — Try malformed or incomplete data, ambiguous streams,
  different run IDs, and outputs that alias a source or linked file. Check whether
  a failed edit leaves the original manifest and extension fields intact.
- **Analysis** — Look for boundary and zero-duration errors, overlapping GPU work
  counted twice, and changes to the denominator, grouping or selected time range.
  Compare CLI and desktop consumers of shared results.
- **GPUI** — Trace input through action, state update and redraw. Check selection
  after reload, cancellation, stale results and independent Base/Head navigation.
  Check both languages and the stability of machine-readable output.
- **Native readers and tools** — Check FFI ownership and bounds, subprocess cleanup,
  cache invalidation, trusted inputs and the header-only attachment path. Distinguish
  viewer dispatch from confirmed navigation. Check both target platforms when
  the diff changes platform code.
- **Delivery** — Look for a regression test that would fail on the prior behavior,
  updated user docs and evidence from the [relevant checks](../../../docs/validation.md).
  Inspect `python3 scripts/verify.py --dry-run --base BASE` for omitted coverage.

Lead with actionable findings ordered by impact. Give the file and line, triggering
input or interaction, observable effect and a way to verify it. If none are found,
say so and identify concrete residual risks or untested environments.
