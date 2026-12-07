---
name: judgment-day
description: "Trigger: judgment day, dual review, adversarial review, juzgar, revisar el cambio, or a change whose Risk line names a high-risk item. Run blind dual review with at most two scoped fix/re-judgment rounds."
license: Apache-2.0
metadata:
  author: gentleman-programming
  version: "2.1-float"
---

## Activation Contract

This is float-ai's review.

Load it when:

- the user asks for a review of a concrete target (a diff, a commit, a branch, a PR), or
- a change you just finished closes with a Risk line that names a high-risk item (data or irreversible effects, security, contracts others consume, concurrency, delivery or environment, or nothing would catch a regression). Say in one line that you are starting the review and why.

Do not load it for passive documentation, for changes with `Risk: none`, or when the user said to skip review for this change.

## Hard Rules

- Resolve matching project skills before starting and pass the same paths to both judges (`jd-judge-a`, `jd-judge-b`) and the fix actor (`jd-fix-agent`).
- Build one complete immutable target as a frozen copy (below), then launch two blind read-only judges in parallel with identical scope and criteria. Judges read the target only in the frozen copy, never in the live folder, which the user or another session may change while they read.
- Each judge returns one neutral findings result and terminates. Wait for both; never accept a partial judgment.
- Two-judge agreement is the corroboration mechanism; there is no separate refuter.
- Only the parent orchestrator merges/persists findings, launches the fix actor (`jd-fix-agent`), and launches scoped re-judgment.
- Fix only severe findings confirmed by both judges. WARNING/SUGGESTION rows remain `info`.
- Permit at most two fix rounds and two scoped re-judgments. Re-judgment sees only the frozen ledger plus fix delta and may record fix-caused defects.
- The only terminal verdicts are `APPROVED | ESCALATED`; never reset or extend an exhausted round budget.
- Judges look through four lenses and start each finding's `claim` with its lens in brackets, such as `[risk]`: risk (exposes, loses or irreversibly changes data, credentials, permissions or contracts), resilience (errors, retries, timeouts, partial writes, concurrency), readability (public APIs, messages, docs and structure others depend on), reliability (logic and behavior that tests should pin).
- A verdict is information, not permission: commit, push, PR and release stay the user's decisions.

## Decision Gates

| Condition | Action |
|---|---|
| Target unclear | Ask one scope question and stop. |
| Both judges confirm severe finding | Ask before round-one correction; then use the bounded fix actor. |
| One judge reports it | Record suspect; do not auto-fix. |
| Judges contradict | Escalate for explicit human decision. |
| Scoped re-judgment fails before round two | Parent may launch the final bounded fix round. |
| Any issue remains after round two | Escalate and stop. |

## Frozen Copy

Judges can read files but cannot run git, so the parent turns the reviewed commit into plain files nobody else edits:

1. Pin the target: the head commit `<head>` and the base `<base>` it is compared with (the commit before the change, or the PR's base).
   Uncommitted work: run `git stash create` and use the commit it prints as `<head>` (it touches neither the tree nor the index; when it prints nothing, there are no tracked changes). It leaves out new untracked files: list them with `git ls-files --others --exclude-standard` and copy them into the frozen copy after step 2.
2. `git worktree add --detach <repo-parent>/<repo>-worktrees/jd-<short-head> <head>`.
3. Write the change next to it, outside the copy: `git diff <base> <head> > <repo-parent>/<repo>-worktrees/jd-<short-head>.diff`, plus the diff of any untracked file copied in step 1 (`git diff --no-index /dev/null <file>`).
4. Give both judges the copy's path and the diff file, never the live folder. The copy has no CodeGraph index, so judges use the file tools there.
5. A scoped re-judgment freezes the fix commit the same way, with the fix delta (`git diff <head> <fix>`) as its diff file.
6. Once the terminal verdict is returned, remove each copy (`git worktree remove <path>`) and its diff file. If a copy's folder is already gone, run `git worktree prune`.

## Execution Steps

1. Build the complete immutable target: freeze it as above and fix the scope both judges will inspect.
2. Launch both read-only judges in parallel (`jd-judge-a`, `jd-judge-b`) against the same frozen copy and diff file.
3. Merge findings into the frozen ledger. On a tracked ODD feature, append the ledger summary to the feature document's `## Log`.
4. Ask before round-one correction; run the fix actor (`jd-fix-agent`) only for confirmed severe IDs. It works in the live folder.
5. Freeze the fix commit, then run both judges again (`jd-judge-a`, `jd-judge-b`) only over the frozen ledger plus that fix delta.
6. Repeat once at most, run independent final verification, return the terminal verdict, then remove the frozen copies.

## Output Contract

Return target identity, round, confirmed/suspect/contradiction/INFO counts, correction work units, scoped re-judgment result, artifact references, skill resolution, and exactly one final `JUDGMENT: APPROVED ✅` or `JUDGMENT: ESCALATED ⚠️`.

## References

- [references/prompts-and-formats.md](references/prompts-and-formats.md) — compact judge/fix prompts and verdict shape.
- [../_shared/skill-resolver.md](../_shared/skill-resolver.md) — how to pass skill paths to the judges and the fix agent.
