<div align="center">
  <img src="packaging/icons/icon-512.png" width="160" alt="Polymate's braces emblem">
</div>

<h1 align="center">Polymate</h1>

<p align="center"><strong>English</strong> · <a href="README.es.md">Español</a></p>

<p align="center"><strong>A desktop home for AI coding agents, with its own kit inside: set up and keep Claude Code in sync from the same window as your agents, terminals, files and previews.</strong></p>

<p align="center">
  <a href="docs/media/polymate.mp4"><img src="docs/media/polymate.jpg" width="820" alt="Polymate in 48 seconds: watch the video"></a>
  <br><a href="docs/media/polymate.mp4">▶ Watch Polymate in 48 seconds</a>
</p>

Polymate is a fork of [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui), the native Rust + [GPUI](https://gpui.rs) desktop app for [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell). It keeps everything that app does, adds Claude Code as an agent engine, and ships the poly kit (`kit/`), the Claude Code setup tool, with a screen inside the app. It is not affiliated with or endorsed by Gentleman Programming; see [FORK.md](FORK.md) for what differs from upstream and how upstream changes come in.

## What it adds

- **Two engines, one app**: each agent tab runs on Gentle Shell (Copilot, ChatGPT and every provider it signs in to) or on Claude Code (your own Claude subscription, on the unmodified `claude -p`). The new-tab menu offers both (**Agent tab** and **Claude agent tab**), a new tab from the keyboard takes the active tab's engine, and each tab keeps its own, saved with the workspace. `POLYMATE_ENGINE=claude` makes tabs with nothing else to go by (the first one, a canvas's agent) start on Claude Code. The setup checklist lists Claude Code and its account as optional, after the model provider: neither is ever picked for you. Everything the app starts for Claude Code (agent tabs, the sign-in check, the setup terminal) and every kit run, whatever the engine, use the app's own Claude profile, `<data dir>/polymate/profiles/default/` (`CLAUDE_CONFIG_DIR` and `POLYMATE_STATE_DIR`): its own sign-in, skills, plugins, MCP servers and conversations, so `~/.claude`, the terminal and Claude Code Desktop are left as they are. The conversations you already have there can be brought in (copied, never moved) from Sessions › Claude Code or Claude profiles, and resumed from Sessions. More profiles (say, one set up for Unity and another for Unreal) are made in Configuration › Agents › Claude profiles, each with its own sign-in, and every workspace picks the one its agents use from its menu (right-click it). From a Claude agent tab, Providers and `/login` open Claude profiles, and Gentle Shell's own screens (Gentle Tower, its model profiles) say they are Gentle Shell's; Configuration › General shows Gentle Shell's card and Claude Code's (the `claude` the app runs, its version and the profiles folder), and every other page stays, Claude profiles included. Claude Code tabs get the same panels as Gentle Shell's (`gentle_ui`: kanban, diagrams, tables, forms, checklists, charts, review and the rest) through a small MCP server the app passes to each tab, which needs Node.js 22.6 or later, and their subagents show in the Helpers chip and the Agents panel, where Stop ends them.
- **Agents that outlive the window** (from upstream): this computer's Gentle Shell agents run in `polymate-server`, so they keep working with the app closed, and other machines and your phone reach them (Configuration › Remote access, [docs/remote.md](docs/remote.md)). Claude Code tabs run from the app on this computer.
- **The poly kit in the app** (Configuration › Agents › Kit): choose your persona, verbosity, permissions, plugins, skills and subagent models, then install, check and update, with the output shown as it runs. The kit sets up both engines: Gentle Shell's own version of its skills and Judgment Day agents go to the Claude profile, and the catalog skills (C4 diagrams through `architecture-docs` among them) and MCP servers go to Gentle Shell too. The screen runs `kit/poly.ps1 api` and reads its JSON events, so the app and the kit's terminal menu (`poly`) always agree. The kit's own guide is [kit/README.md](kit/README.md).

Everything else, from agent tabs and workspaces to generative UI, music and the in-app browser, comes from upstream: the [features guide](docs/features.md) describes it, and [docs/upstream-README.md](docs/upstream-README.md) is the original README. [docs/gentle-parity.md](docs/gentle-parity.md) lists what Gentle Shell does and which of it Claude Code tabs get.

## Two engines: what each tab has

Claude Code is a separate engine, not a Gentle Shell provider, because a Claude subscription only runs in Anthropic's own `claude`: Anthropic does not allow its plan to be routed into other tools, so Gentle Shell cannot use it. Polymate runs Claude Code itself, in its own tabs, next to Gentle Shell's. Each tab keeps the engine it was opened with (**Agent tab** or **Claude agent tab** in the new-tab menu), and most of the app works the same on both, but some things belong to one engine only. Something you set up in one engine does not appear in the other:

| | Gentle Shell tabs | Claude Code tabs |
| --- | --- | --- |
| Models | Copilot, ChatGPT and every provider Gentle Shell signs in to | Your Claude subscription |
| Sign-in | Providers | Configuration › Agents › Claude profiles |
| Skills, plugins, MCP and settings | Gentle Shell's home, plus the project's `.pi/` | The workspace's Claude profile, plus the repository's `.claude/` |
| `/` commands | Gentle Shell's (`/gentle:…`) | Claude Code's, plus the app's `/mode`, `/music`, `/voice` and `/tower`; a `/gentle:…` command says it is Gentle Shell's instead of running |
| Model and effort per agent | Gentle Shell's model profiles (`/gentle:profiles`) | The kit's subagent models (Configuration › Agents › Kit); the tab's model and effort pickers set the main agent's |
| With the app closed | Agents keep working in `polymate-server` | Tabs stop, and resume their conversation when the app opens again |
| Other machines and your phone | Yes (Configuration › Remote access) | No: this computer only |

Both engines get the chat, the panels, helpers and subagents, voice dictation, the music player, Gentle Tower and the workspaces, files, terminals and browser around them. The poly kit (Configuration › Agents › Kit) installs its skills and settings into both engines at once, so a skill you add with it is there for both. A skill you add by hand goes to one engine only. In each tab, the `/` menu shows the skills that engine can use in that folder and where each one comes from. [docs/gentle-parity.md](docs/gentle-parity.md) lists Gentle Shell's features one by one and which of them Claude Code tabs get.

## Panels and UI templates

Agents can answer with an interactive panel instead of text: a diagram, kanban board, checklist, table, form, chart, sequence diagram, data model (ERD), state machine, timeline, change review or a small html page. You don't open these yourself, the way you open the Canvas: ask the agent ("show me a kanban board for the login feature", "draw the architecture as a diagram") and it picks the kind. In Proactive mode (Configuration › Agent UI) it also shows one on its own when a panel says it better than prose.

A panel is two-way. Move cards, check items, edit cells or fill in a form; your edits collect as changes, and **Send to agent** (with an optional note) tells the agent exactly what changed, so it carries on from your version. The panel's toolbar also has:

- **Pin**: keeps the panel in a side panel of the tab while you scroll, still updating live.
- **Expand**, **Undo** and **+** (add a card, row or item).
- **Export**: copy or save it (Markdown, CSV, Mermaid, PNG…), ask the agent to add it to the docs, or **Save as template**.

**UI templates** let you reuse a panel you already built in another conversation. There are no built-in templates: the list holds only the panels you saved.

1. Ask the agent for a panel and shape it the way you want.
2. In its toolbar, open **Export › Save as template**. It is saved under the panel's title (a notice says which).
3. In any agent tab, type `/ui-template <name>` (for example `/ui-template Login feature`; the name ignores case) to insert it. The agent sees it and can keep working with it.
4. `/ui-template` with no name opens the templates manager, where you insert, rename or delete them.

Templates are saved in the app's data folder (`genui-templates`) and work in every agent tab, also with Agent UI set to Off. On Claude Code tabs the panels tool is called `mcp__polymate__ui` and needs Node.js 22.6 or later; Gentle Shell tabs call it `gentle_ui`.

## Build from source

Needs Rust 1.88 or newer, Claude Code or Gentle Shell (with Node.js) for agent tabs, and PowerShell 7 for the kit ([requirements](docs/install.md#requirements)).

```bash
git clone https://github.com/FloatBatti/polymate.git
cd polymate
cargo run --release -- .
```

`.` opens the current folder as a workspace. `POLYMATE_DATA_DIR=<folder>` runs a separate copy with its own workspaces and settings.

## Icons

The icons are generated from the emblem in `crates/app/src/shared/banner.rs`: run `python packaging/icons/generate.py`, then `python packaging/icons/render.py` (needs Pillow) on any system, or `packaging/icons/generate.sh` on macOS.

<a id="license"></a>

## Credits and license

MIT, see [LICENSE](LICENSE). The original app is the work of the gentle-shell-gpui contributors listed in [CREDITS.md](CREDITS.md); the in-app About page shows the same list.

> **Trademark notice:** The gentle-shell™ and gentle-pi™ names and associated logos are trademarks of Alan Buscaglia. The MIT License applies to the code; it does not permit implying endorsement or official affiliation. See Gentle Shell's [TRADEMARKS.md](https://github.com/Gentleman-Programming/gentle-shell/blob/main/TRADEMARKS.md).
