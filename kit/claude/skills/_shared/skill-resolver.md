# Skill Resolver

Any agent that delegates work to subagents uses this protocol to pass the relevant skills to them.

## Why this exists

Subagents start without the skills the parent session can see. The parent knows which skills exist from the skill list Claude Code puts in its context; a subagent only learns about a skill when the parent hands it the path.

## When to apply

Before every subagent launch that reads, writes, reviews, tests, documents or creates project artifacts. Skip it only for purely mechanical commands.

## The protocol

### Step 1: Know the skills

Use the skill list Claude Code gives the session: each entry has a name and a description. A skill lives at:

- `~/.claude/skills/<name>/SKILL.md` for user skills,
- `<project>/.claude/skills/<name>/SKILL.md` for project skills,
- the plugin's own `skills/<name>/SKILL.md` for plugin skills (`plugin:skill` names).

When the list is not in context, scan those folders for `*/SKILL.md`.

### Step 2: Match relevant skills

| Context | Match against |
| --- | --- |
| Code and files | The description mentions the language, framework, tool or path |
| Task and action | The description mentions the action: PR, review, docs, tests, commits, release |

Prefer the smallest useful set, at most five, code context before task context. A project skill wins over a user skill with the same intent.

### Step 3: Pass skill paths

Pass paths, not summaries:

```markdown
## Skills to load before work

Read these exact files before reading, writing, reviewing, testing, or creating artifacts:

- /absolute/path/to/skills/work-unit-commits/SKILL.md
```

The subagent reads those files before task-specific work. `SKILL.md` is the source of truth.

### Step 4: Report resolution

Subagents report `skill_resolution`:

- `paths-injected`: received exact skill paths and loaded them.
- `fallback-path`: no paths received; loaded skills it found itself.
- `none`: no skills loaded.

When a subagent reports anything other than `paths-injected`, the parent passes exact paths in its next delegation.

## Integration points

- **ODD**: exploration, implementation and verification delegations.
- **judgment-day**: Judge A, Judge B and the fix agent.
