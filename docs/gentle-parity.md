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
| design | done | Copied as `design` (run as `/design`), its tool and command names rewritten to the ones Claude Code tabs get (`skillText` in `gentle.json`); outside the app (no `mcp__polymate__design`) it falls back to `comments.json`, as the skill says. |
| gentle-ai-explore, gentle-ai-verify, gentle-ai-worker | done | Copied, tools renamed to Claude Code's in the frontmatter and the text (web tools to `WebSearch` and `WebFetch`, `mem_save` to Engram's MCP tool, `subagent_*` to `Agent`); sentences about tools Claude Code lacks are dropped (`agentText` in `gentle.json`); CodeGraph and Engram tools are added (`claudeTools`); the verifier's helpers (`scripts/prepare-verifier.mjs`, `scripts/run-probe.mjs`) are named in Claude Code's settings `env`, as Pi's agent runner does. They replace the kit's old `odd-*` agents. |
| review-risk, review-resilience, review-readability, review-reliability, review-refuter | done | Gentle AI's installer writes them for Claude Code; the kit takes them from it (`installer` in `gentle.json`) and gives them the chosen preset's model and effort, as the other subagents (`models.json`). |
| review-validator | n/a | A role Gentle Shell's in-process reviewer routes by key (`PROVIDER_REVIEW_ROLES` in gentle-pi's `lib/agents-config.ts`), never installed as an agent file, so there is nothing to copy. |
| gentle-ai (harness rules), orchestrator assets | done | Gentle AI's installer (`gentle-ai install --agent claude-code`, the binary the package carries) writes their Claude Code edition; the kit runs it in a staging folder and puts its CLAUDE.md above poly's own rules. |
| skill-registry, go-testing | done | From Gentle AI's installer, with its `skill-registry refresh` hook. |
| rdd-defect-workflow, provider-defect-report | n/a | For fixing Gentle AI's own review and provider defects. |

## Extensions

| Extension | What it does | Status | How |
| --- | --- | --- | --- |
| gentle-ui (`gentle_ui`) | Panels: kanban, diagrams, tables, forms, charts | done | MCP server `mcp__polymate__ui` (`features/genui/gentle-ui-mcp.mjs`) |
| gentle-design | `/gentle:design`, `gentle_design`, `gentle_design_comments`: HTML artboards on a local canvas, comments, implement handoff | done | `gentle-ui-mcp.mjs` also runs the installed package's `extensions/gentle-design.ts` (types stripped as it loads), served as `mcp__polymate__design` and `mcp__polymate__design_comments`; the canvas opens in the app's browser surface from the result, canvas comments come back as the user's message, and the canvas stops with the tab. The `/gentle:design` command is the `design` skill's `/design`. |
| gentle-ai review (RDD) | `/gentle:rdd`, `gentle_review*`, frozen scope, receipts, the four lenses, refuter and validator slots | done | Owned by the `gentle-ai` binary, which supports Claude Code itself (`--agent claude-code`, a tool-free Claude reviewer per lens): Gentle AI's installer gives the profile its review rules, agents and hooks, the app puts `gentle-ai` on the tab's PATH, and `/rdd` is the kit's command for `gentle-ai review mode` |
| ask-user-question, ask-user-choice | Structured questions | done on `fix/claude-tabs` | Claude Code's AskUserQuestion answered in the app's dialog (ee8af881) |
| ExitPlanMode | Plan approval | done on `fix/claude-tabs` | Shown as a confirmation (ee8af881) |
| gentle-agents | Subagents, jobs, per-agent model routing | n/a | Claude Code's own subagents; Helpers and Jobs read their task records; models per agent in the kit's `models.json` |
| gentle-todo | `todo` tool | n/a | Claude Code's TodoWrite |
| gentle-music | Player | done | App's `/music` |
| gentle-stats, gentle-tps, runtime-metrics, gentle-notifications | Usage, speed, notifications | done | App's Usage & stats and notifications |
| gentle-shell | TUI panels and commands | n/a | The app's own views |
| gentle-tower | Sessions hub | done | Gentle Shell's web tower, in the app's Tower tab, for every engine: Claude Code tabs on this computer publish a floor in its hub and format (`gentle_core::tower_floor`, `features/session/tower.rs`), take its messages and helper cancels from their inbox, and refuse commands, shell lines and the permission and review switches. `/tower` opens it from a Claude Code tab |
| gentle-voice | Dictation, push-to-talk | done | The composer's microphone, every engine: `features/voice/voice-bridge.mjs` runs the installed package's own voice modules (`lib/voice-*.ts`) under Node, so the model, runtime, voice folder and worker are Gentle Shell's. The first click asks before downloading (sizes, folder, licenses); click again to stop; the text goes in at the cursor and is never sent. `/gentle:voice` (`/voice` on Claude Code) is the same button. No push-to-talk key: the button only |
| session-scratch | Scratch files per session | port (M) | A Claude Code hook, if wanted |
| gentle-fast | Fast mode | n/a | Claude Code's `/fast` |
| gentle-guide, startup-banner, resume-hint, star-prompt, quiet-tools, pi-pretty | Terminal UX | n/a | Terminal only |
| desktop-feed, desktop-rpc, program-identity, agent-status, herdr-*, child-context, child-safety, nan-provider | Pi plumbing | n/a | The app's Claude Code engine and Claude Code's permissions |
| Claude bridge (`pi-claude-bridge`) | Gentle Shell on a Claude subscription | not supported | Removed from the app: Anthropic does not allow routing plan credentials into other harnesses |

## Order

1. session-scratch, if wanted: a Claude Code hook.
