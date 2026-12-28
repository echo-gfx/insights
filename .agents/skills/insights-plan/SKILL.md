---
name: insights-plan
description: Plan or resume a multi-session Echo Insights task, coordinate parallel writers, or settle a cross-crate interface. Use a short brief for a single focused fix.
---

# Plan or resume a change

1. Read the [crate map](../../../docs/architecture.md) and [product scope](../../../docs/PLAN.md)
   for the affected path. Inspect `git status --short --branch`, `git worktree list`,
   recent commits and local changes. Confirm which branch or commit is the base.
2. Look for the task in [docs/plans](../../../docs/plans/). Reconcile recorded
   progress with the actual diff and tests before continuing. For a new complex
   task, copy the [template](../../../docs/plans/TEMPLATE.md) to a descriptive
   file in the same directory. For a small fix, keep the goal, scope and check
   in the conversation.
3. Start with an observable result such as a fixture's CLI output or a GPUI
   interaction. Identify which contract crosses layers, who owns it, and the
   smallest milestone that can demonstrate it. Include non-goals and any
   compatibility or trust boundary that matters.
4. For concurrent work, agree on the shared contract first. Record each writer's
   branch, owned paths, dependencies and acceptance check. Use the
   [worktree procedure](../../../CONTRIBUTING.md#parallel-work-and-handoff).
   Assign one integrator to shared files, decisions and the plan. Keep review
   read-only. Work serially if ownership overlaps.
5. At each milestone, record the evidence or the exact blocker. On handoff,
   identify the next action and any missing tests. The integrator checks the
   combined diff against the original base before marking the plan complete.

Keep paths repository-relative. Summarize results instead of pasting captures,
private traces or build logs. A plan does not authorize publishing changes.
