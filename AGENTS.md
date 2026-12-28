# Working on Echo Insights

Echo is a local graphics debugging workbench for Windows and Linux. Start with
[product boundaries](docs/PLAN.md) for feature decisions and the
[crate map](docs/architecture.md) for implementation and test locations.

## Start a task

- Check `git status --short --branch` and the current diff before editing. Preserve
  unrelated work, including untracked files. Check the task's base before comparing.
- For a focused fix, state the expected behavior and how to reproduce it. For a
  change spanning sessions, multiple writers or a cross-crate design decision,
  use [`$insights-plan`](.agents/skills/insights-plan/SKILL.md). Resume the
  existing task file in [docs/plans](docs/plans/) when available.
- Give each concurrent writer a separate branch and worktree. Assign shared
  interfaces, manifests, lockfiles and the task plan to one integrator. Use the
  [handoff format](CONTRIBUTING.md#parallel-work-and-handoff) between writers.
- Follow the user's requested scope for commits, pushes and PRs. Keep local
  captures, reports, logs, credentials and machine-specific paths out of Git.

## Build and check

Run from the repository root. On Linux, `nix develop --no-write-lock-file`
provides nightly Rust, Python and native build dependencies. See
[setup](CONTRIBUTING.md#development-environment) for other environments.

```sh
python3 scripts/verify.py --dry-run
python3 scripts/verify.py
```

- Use [`$insights-verify`](.agents/skills/insights-verify/SKILL.md) to choose
  focused checks and interpret failures. The [suite table](docs/validation.md#local-verification)
  lists manual options. Use `--base REF` for stacked work.
- The CLI defaults to the desktop feature. Keep the stable headless build working
  with `cargo test --locked -p insights-cli --no-default-features`. GUI checks need
  nightly. Run `python3 scripts/verify.py full` for shared or integrated changes.
- Use [`$insights-review`](.agents/skills/insights-review/SKILL.md) for a review
  request. All three workflows are readable as Markdown without a skill client.

## Review guidelines

- Keep shared statistics and time-window semantics in `insights-query`. Preserve
  integer nanoseconds, stream identity and warnings about ambiguous associations.
  Require explicit IDs or calibrated clocks for cross-file correlation.
- Keep Base and Head selections, viewports, linked files and event IDs independent.
  Exercise stale async completions and real input events in GPUI interaction tests.
- Open or replay only trusted captures. A primary `.rdc` can replay in a worker.
  A manifest attachment gets a header scan. Preserve cancellation, cache bypass
  and the distinction between launching a viewer and verifying an event selection.
- Protect source files, linked captures and unknown manifest fields on writes.
  Keep vendored files unmodified. Follow [third-party policy](third_party/README.md)
  for build-time patches and retain upstream notices.
- Update both locale catalogs for user-visible text. Keep JSON keys, marker names,
  paths and IDs stable across languages. Sync affected CLI, guide or tutorial docs.
- Add a regression test for observable fixes. Report the commands actually run,
  their results, and hardware or platforms left unverified. Keep downloads,
  tool installation, performance benchmarks and live replay separate from local
  verification. See [validation boundaries](docs/validation.md).
