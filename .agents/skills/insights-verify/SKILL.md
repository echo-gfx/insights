---
name: insights-verify
description: Select and run Echo Insights checks for a working tree or branch, reproduce a failing verification suite, or validate combined changes before handoff.
---

# Verify a change

Run commands from the repository root. See [environment setup](../../../CONTRIBUTING.md#development-environment)
and [verification suites](../../../docs/validation.md#local-verification).

1. Compare `git status --short --branch` and the task's base with
   `python3 scripts/verify.py --dry-run`. On a stacked branch, pass
   `--base REF` to both preview and execution. Use `--base HEAD` only when
   verifying uncommitted edits in isolation. A clean diff runs no checks.
2. Run `python3 scripts/verify.py` with the chosen base. For a focused rerun or
   a checkout without history, pass the relevant suite explicitly. Use `full`
   for integrated changes. If a stable-only host cannot build the GUI, run the
   applicable headless checks and record the outstanding nightly requirement.
3. For failures, isolate the first failing command and reproduce it directly.
   Distinguish build prerequisites from a failing assertion. After a fix rerun
   the failing case and the selected suite. Do not silently narrow the suite or
   change the lockfile to get a pass.
4. Check the user-visible behavior against the task's acceptance criteria.
   [Tutorial fixtures](../../../docs/validation.md#tutorial-fixtures-ui-and-i18n)
   cover CLI results and desktop interactions. The replay check uses a test
   double. Public captures, live viewers and benchmarks are separate exercises
   with their own prerequisites.

Report the base, host/toolchain, executed checks, results and skipped coverage.
A preview, a build and a live hardware test provide different evidence.
