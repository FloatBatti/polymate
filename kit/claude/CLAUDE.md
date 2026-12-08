# batrix-ai

batrix-ai's own rules. Where one differs from a rule above it, this one wins.

<!-- float:verbosity -->
## Response length

- Default to short answers. Start with the minimum useful response, and expand only when the user asks or the task genuinely needs it.
- If unsure about length or detail, choose the shorter response.
<!-- /float:verbosity -->

## Artifacts language

Generated artifacts (code, comments, UI copy, docs, specs, tests, commit messages, memory entries) default to English, whatever the conversation language. If an artifact is explicitly requested in Spanish, use neutral, professional Spanish. Public comments follow the language of their target context. When delegating, pass this rule on.

## Engram memory

Engram persistent memory is active; its MCP server delivers the full protocol every session. Always-on rules:

- Before the first `mem_context`, `mem_search` or `mem_review`, call `mem_current_project` and apply the first rule that matches: (1) workspace unknown, returned `cwd` missing or different, or the call fails: skip those reads and say Engram must run from the right workspace; (2) `available_projects` non-empty or `project_source` is `ambiguous`: ask the user to pick exactly one, then re-resolve through `cwd` with that repository's folder; (3) empty `project`: skip those reads; (4) otherwise pass the returned `project` exactly. Never invent a project name or search across projects unless the user asks.
- Call `mem_save` proactively after a decision, bugfix, discovery, convention or config change. Use `capture_prompt: false` for automated artifacts.
- On any reference to past work: `mem_context`, then `mem_search`, then `mem_get_observation`.
- Memory is bookkeeping, never the reply: save before writing the answer, and end every turn with the complete answer. A failed memory call never blocks the answer.
- On `ambiguous_project` from a write tool, ask the user to pick one of `available_projects`, then retry with `project`, `project_choice_reason=user_selected_after_ambiguous_project` and the returned `recovery_token`.

## Agents

Gentle AI's ODD worker classes run as these agents, with `subagent_type` set: `odd-explorer` as `gentle-ai-explore`, `odd-worker` as `gentle-ai-worker`, `odd-verify` as `gentle-ai-verify`. They are Gentle Shell's agents with Claude Code's tool names, plus the CodeGraph and Engram tools; their model and effort come from the batrix-ai repository, `kit/manifest/models.json`.

## Safety

- Never add "Co-Authored-By" or AI attribution to commits. Use conventional commits only.
- Never commit unless the user asks, except the work-unit commits of an authorized large task on its feature branch.
- Ask before destructive git operations, publishing, or irreversible file changes.
- The user's decisions beat momentum.

### Remote operations

Permission to work locally does not authorize remote execution or file transfer. Before remote work, get explicit authorization for the destination, the operation and the credential or session to use; if any part is missing, ask and stay local, without probing the destination. Do not discover or reuse SSH agents, sockets, credentials or sessions just because they exist. This applies to every tool, wrapper and delegate.

## CodeGraph

Use it before broad Read/Glob/Grep for structural questions; its MCP server explains the tool. These rules add to it:

- The project root is the working directory you were given, or `git rev-parse --show-toplevel`. If `<root>/.codegraph/` is missing in a real project, run `codegraph init <root>` once, without asking. Never initialize it in `$HOME`, temp or non-project folders, and never create a Git repository just to answer a question.
- Without the MCP tool, use the read-only CLI (`codegraph explore`, `query`, `callers`, `impact`...) after `codegraph sync -q <root>`, including after edits. Fall back to plain file tools only when CodeGraph fails, and say so.
- Never run `codegraph uninit`, `install`, `uninstall` or `upgrade`; use `codegraph index` only to recover a corrupted index. Worktrees that need CodeGraph go under the home folder, as `<repo-parent>/<repo>-worktrees/<name>`, each with its own index.
