# Local collaboration and verification

**Complete** · Branch `chore/agent-infra` · Base `main` at `3ff70b5`

## Outcome

A contributor or coding agent can find the owning crate, split work with another
writer, resume a task from Git, and run the relevant checks on Linux or Windows.
Keep application behavior, release workflows and the existing Rust CI matrix intact.
No remote agents, credentials or automatic publishing are needed.

## Ownership and decisions

The integrator owns the contributor docs, skills, verification scripts, Nix shell
and one Linux lint step in a dedicated worktree. A separate reviewer tests
handoff using only the contents of that worktree.

- Following [OpenAI's work on repository guidance](https://openai.com/index/harness-engineering/)
  and the [Agents SDK workflows](https://developers.openai.com/blog/skills-agents-sdk),
  keep the root instructions short and load detailed skills per task.
- Keep the product scope in [PLAN.md](../PLAN.md). Adapt the
  [execution plan pattern](https://developers.openai.com/cookbook/articles/codex_exec_plans)
  to one file per complex task so two tasks need not edit the same progress log.
  Following [Anthropic's handoff practice](https://www.anthropic.com/research/effective-harnesses-for-long-running-agents),
  record the next action and evidence before switching sessions.
- Use [GPUI's approach to regression tests](https://github.com/zed-industries/gpui/blob/main/AGENTS.md)
  for desktop changes. Exercise actual interactions and identify any platform gaps.
- Use Python's standard library, already used for the replay check. Keep the
  scripts usable without a particular agent client or third-party Python package.
- Run the local Cargo test runner. CI still exercises nextest, stable Windows,
  dependency policy and the desktop binary.

## Milestones and evidence

- [x] Publish [agent guidance](../../AGENTS.md), a [crate map](../architecture.md),
  a [handoff procedure](../../CONTRIBUTING.md#parallel-work-and-handoff) and
  three skills. All three passed the Codex skill creator's metadata validator.
- [x] Run the `cli`, `gui`, `data` and `replay` suites separately in the Nix
  shell on Linux/WSL. All passed. The public capture test stayed opt-in.
- [x] Run `python3 scripts/verify.py infra` in a clean depth-one checkout without
  a local main branch. It passed and rejected deliberately broken metadata,
  missing documents and stale anchors in disposable copies.
- [x] Preview the change with `python3 scripts/verify.py --dry-run`. The CI and
  Nix changes selected `full`. Both the automatic and explicit full runs passed
  on Linux/WSL with nightly Rust. The tutorial reported 3 of 13 frames over
  budget and a GBuffer mean of 9 ms versus 5 ms, with identical English and
  Chinese JSON output.
- [x] Exercise stable Rust with a custom build directory containing spaces.
  The CLI and replay suites passed on Linux. On native Windows with MSVC,
  `infra`, `cli`, `replay` and `data` passed.
- [x] Resume from a fresh session. The reviewer identified the base, ownership,
  completed checks and next step. Clarified how to share an uncommitted plan
  before starting another worktree. Reviewed the diff and verified the
  original checkout's staged, unstaged and untracked contents were unchanged.

## Remaining coverage

Windows GUI behavior, live GPU replay and external recordings were outside
this verification. See the [validation guide](../validation.md) for those
separate checks. The existing hosted CI matrix remains in place.
