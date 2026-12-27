# Contributing to Echo Insights

[Architecture](docs/architecture.md) · [Product scope](docs/PLAN.md) · [Verification](docs/validation.md) · [Agent instructions](AGENTS.md)

Start with a recording, a command or a user interaction that demonstrates the
change. The [tutorial](docs/getting-started.md) uses checked-in synthetic data.
Use a minimal synthetic fixture when a real capture contains private information.

## Development environment

Use Git, Python 3.10+ and a C/C++20 compiler. The headless CLI supports stable
Rust 1.89+. Desktop development needs nightly Rust. Install rustfmt for local
checks and Clippy for the full suite.

On Linux, enter the [Nix shell](flake.nix) with
`nix develop --no-write-lock-file`. For a system install, see the
[Linux CI packages](.github/actions/setup-linux-deps/action.yml). On Windows,
use the MSVC Rust toolchain and Visual Studio C++ build tools. Substitute
`python` or `py -3` for `python3` on Windows.

From the repository root, try one path through the application.

```sh
cargo run --locked -p insights-cli --no-default-features -- analyze fixtures/pacing.manifest.json --format json
cargo run --locked -p insights-cli -- gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

The first command reports 13 measured frames and 3 over budget. The second
opens a comparison where the GBuffer mean drops from 9 ms to 5 ms.

## Choose a workflow

For a small change, a short brief in the issue or conversation is enough. Give
the expected behavior, the affected area and one way to test it. For example,
a fix to a session menu should describe the keystrokes, the expected focus and
the GPUI regression test.

For multiple writers, work across sessions or a shared interface decision, copy
the [task template](docs/plans/TEMPLATE.md) to `docs/plans/<short-task-name>.md`.
Keep it with the change in Git. Record decisions, progress and evidence as you go.
Update its status in place so references stay valid. See the
[infrastructure example](docs/plans/agent-infrastructure.md).

Codex can discover the [repository skills](.agents/skills/). Use
[`$insights-plan`](.agents/skills/insights-plan/SKILL.md) to coordinate,
[`$insights-verify`](.agents/skills/insights-verify/SKILL.md) to verify, and
[`$insights-review`](.agents/skills/insights-review/SKILL.md) to review. Other
clients and human contributors can follow the same files and shell commands.
No model credentials or global configuration are required to run the checks.

## Parallel work and handoff

1. Inspect `git status --short --branch`, `git worktree list` and the intended
   base. Give each concurrent writer a branch and worktree based on the agreed
   commit. For example, from the main checkout run
   `git worktree add -b fix/menu-focus ../insights-menu-focus main`.
   A new worktree starts from committed files. If the plan or interface only
   exists in a local diff, share the patch or use a base commit that includes it
   before starting another writer.
2. Assign one writer per path. The integrator owns the plan, shared types, Cargo
   manifests, lockfile and any overlapping files such as locale catalogs. Agree
   on the needed keys or type changes before editing these areas. Reviewers
   inspect the diff without editing the writer's checkout.
3. Each writer runs the relevant checks and hands off the branch or patch. The
   integrator reconciles the changes, checks the combined diff and runs the
   full suite. Leave unrelated worktrees and local changes intact.

Use this compact handoff in a conversation, issue or PR. Include only the fields
that matter for the task.

```text
Goal and base
Branch or patch, owned paths and shared interface decisions
Completed behavior and remaining work
Commands run, results, host and gaps
Next action and owner
```

## Before review

- Reproduce fixes with a regression test, including a failing case before the
  fix when practical. Follow [AGENTS.md](AGENTS.md#review-guidelines) for
  project-specific constraints.
- Preview `python3 scripts/verify.py --dry-run`, then run `python3 scripts/verify.py`.
  Check the [suite table](docs/validation.md#local-verification) when working
  with a different base or a host that only supports the headless CLI.
- Review the diff and untracked files. Keep synthetic examples and both
  translations in sync when changing visible behavior. Explain platform or
  hardware gaps in the [PR template](.github/pull_request_template.md).
  Send only artifacts you have reviewed for private data.
