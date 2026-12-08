# Gentle Shell on Claude Code tabs

What Gentle Shell does, whether a Claude Code tab gets it, and how the rest gets there. Gentle Shell's npm package (`gentle-pi`) stays the one source: the kit copies its skills and agents at install (`kit/manifest/gentle.json`), and its extensions reach Claude Code tabs as MCP servers the app passes to each tab, as `gentle_ui` does.

A Claude Code tab runs the unmodified `claude` binary with the person's own sign-in (`crates/pi-rpc/src/claude.rs`). Nothing here routes a Claude subscription into Gentle Shell: the app does not support Pi's Claude bridge.

Status: **done** (a Claude Code tab has it), **copy** (a file the kit can copy as it is), **port** (needs work, route given), **n/a** (Claude Code or the app already covers it, or it is Pi's own plumbing).

## Skills and agents

| Gentle Shell | Status | How |
| --- | --- | --- |
| branch-pr, chained-pr, cognitive-doc-design, comment-writer, gentle-ui-design, issue-creation, judgment-day, skill-creator, skill-improver, work-unit-commits | done | Copied by the kit (`gentle.json`). |
| tui-design | done, partly | Copied; its capture step runs a Gentle Shell checkout's `scripts/shell-snapshot.mjs`, and its mockups go through `design`. |
| jd-judge-a, jd-judge-b, jd-fix-agent | done | Copied, tools renamed to Claude Code's. |
| design | done | Copied as `design` (run as `/design`), its tool and command names rewritten to the ones Claude Code tabs get (`skillText` in `gentle.json`); outside the app (no `mcp__batrix__design`) it falls back to `comments.json`, as the skill says. |
| gentle-ai-explore, gentle-ai-verify, gentle-ai-worker | done | Copied, tools renamed to Claude Code's in the frontmatter and the text (web tools to `WebSearch` and `WebFetch`, `mem_save` to Engram's MCP tool, `subagent_*` to `Agent`); sentences about tools Claude Code lacks are dropped (`agentText` in `gentle.json`); CodeGraph and Engram tools are added (`claudeTools`); the verifier's helpers (`scripts/prepare-verifier.mjs`, `scripts/run-probe.mjs`) are named in Claude Code's settings `env`, as Pi's agent runner does. They replace the kit's old `odd-*` agents. |
| review-risk, review-resilience, review-readability, review-reliability | port | Driven by the review controller (`gentle_review_*`): see Review below. |
| gentle-ai (harness rules), orchestrator assets | done, Claude edition | Pi builds them into every turn in code (`extensions/gentle-ai.ts`, `before_agent_start`), so there is no file to copy; the kit's `CLAUDE.md` is their Claude Code edition: the same ODD rules with Claude Code's tools and Gentle Shell's agents. |
| skill-registry | n/a | Claude Code lists and triggers skills itself. |
| rdd-defect-workflow, provider-defect-report | n/a | For fixing Gentle AI's own review and provider defects. |

## Extensions

| Extension | What it does | Status | How |
| --- | --- | --- | --- |
| gentle-ui (`gentle_ui`) | Panels: kanban, diagrams, tables, forms, charts | done | MCP server `mcp__batrix__ui` (`features/genui/gentle-ui-mcp.mjs`) |
| gentle-design | `/gentle:design`, `gentle_design`, `gentle_design_comments`: HTML artboards on a local canvas, comments, implement handoff | done | `gentle-ui-mcp.mjs` also runs the installed package's `extensions/gentle-design.ts` (types stripped as it loads), served as `mcp__batrix__design` and `mcp__batrix__design_comments`; the canvas opens in the app's browser surface from the result, canvas comments come back as the user's message, and the canvas stops with the tab. The `/gentle:design` command is the `design` skill's `/design`. |
| gentle-ai review (RDD) | `/gentle:rdd`, `gentle_review*`, frozen scope, receipts, the four lenses, refuter and validator slots | port (L) | Rebuild on Claude Code's subagents or wrap the controller in an MCP server; judgment-day covers the lighter review today |
| ask-user-question, ask-user-choice | Structured questions | done on `fix/claude-tabs` | Claude Code's AskUserQuestion answered in the app's dialog (ee8af881) |
| ExitPlanMode | Plan approval | done on `fix/claude-tabs` | Shown as a confirmation (ee8af881) |
| gentle-agents | Subagents, jobs, per-agent model routing | n/a | Claude Code's own subagents; Helpers and Jobs read their task records; models per agent in the kit's `models.json` |
| gentle-todo | `todo` tool | n/a | Claude Code's TodoWrite |
| gentle-music | Player | done | App's `/music` |
| gentle-stats, gentle-tps, runtime-metrics, gentle-notifications | Usage, speed, notifications | done | App's Usage & stats and notifications |
| gentle-shell | TUI panels and commands | n/a | The app's own views |
| gentle-tower | Sessions hub | port (M) | App-side view over the app's sessions |
| gentle-voice | Dictation, push-to-talk | port (M) | App-side, in the composer, for every engine |
| session-scratch | Scratch files per session | port (M) | A Claude Code hook, if wanted |
| gentle-fast | Fast mode | n/a | Claude Code's `/fast` |
| gentle-guide, startup-banner, resume-hint, star-prompt, quiet-tools, pi-pretty | Terminal UX | n/a | Terminal only |
| desktop-feed, desktop-rpc, program-identity, agent-status, herdr-*, child-context, child-safety, nan-provider | Pi plumbing | n/a | The app's Claude Code engine and Claude Code's permissions |
| Claude bridge (`pi-claude-bridge`) | Gentle Shell on a Claude subscription | not supported | Removed from the app: Anthropic does not allow routing plan credentials into other harnesses |

## Order

1. Review (RDD) on Claude Code.
2. Voice and Tower in the app, for every engine.
