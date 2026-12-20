<div align="center">
  <img src="packaging/icons/icon-512.png" width="160" alt="Polymate's braces emblem">
</div>

<h1 align="center">Polymate</h1>

<p align="center"><strong>English</strong> · <a href="README.es.md">Español</a></p>

<p align="center"><strong>A desktop home for AI coding agents, with its own kit inside: set up and keep Claude Code in sync from the same window as your agents, terminals, files and previews.</strong></p>

https://github.com/user-attachments/assets/d0983b5e-9054-4f1d-a82b-c5ab2751af4e

Polymate is a fork of [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui), the native Rust + [GPUI](https://gpui.rs) desktop app for [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell). It keeps everything that app does, adds Claude Code as an agent engine, and ships the poly kit (`kit/`), the Claude Code setup tool, with a screen inside the app. It is not affiliated with or endorsed by Gentleman Programming; see [FORK.md](FORK.md) for what differs from upstream and how upstream changes come in.

> [!IMPORTANT]
> **Why Polymate exists.** A Claude subscription only runs inside Anthropic's own `claude`: Anthropic does not allow the plan to be routed into other tools, so Gentle Shell (and the app it was built for) cannot use it. Polymate runs the official, unmodified `claude` itself, in its own agent tabs, next to Gentle Shell's. Your Claude plan and your Copilot, ChatGPT or other providers work side by side in one window, each through the tool its provider allows.

## What Polymate adds

None of this is in gentle-shell-gpui:

| | What you get | Where |
| --- | --- | --- |
| 🤖 | **Claude Code as a second engine.** Claude agent tabs on your own subscription, beside Gentle Shell tabs; each tab keeps its engine, saved with the workspace. | New-tab menu › **Claude agent tab** |
| 👤 | **Claude profiles.** Each with its own sign-in, skills, plugins, MCP servers and conversations, so `~/.claude`, the terminal and Claude Code Desktop stay as they are. Each workspace picks its profile (one for Unity, another for Unreal…). | Configuration › Agents › Claude profiles |
| 📥 | **Your Claude Code conversations, brought in.** Copied (never moved) from `~/.claude` and resumed from Sessions. | Sessions › Claude Code |
| 🧩 | **Panels in Claude tabs.** The same kanban, diagrams, tables, forms, charts and change review as Gentle Shell tabs, through a small MCP server the app passes to each tab (Node.js 22.6+). | Ask the agent |
| 👥 | **Claude subagents, live.** They show in the Helpers chip and the Agents panel, where Stop ends them. | Agents (⌘⇧A) |
| 🧰 | **The poly kit inside the app.** Persona, verbosity, permissions, plugins, skills and subagent models, installed into **both** engines at once, with the output shown as it runs. | Configuration › Agents › Kit |
| 🔌 | **Claude plugins per profile.** Find, install, turn on or off and remove them from the app. | Configuration › Agents › Claude plugins |
| 🛰️ | **MCP servers from Configuration.** Each engine's servers one per row (secrets hidden), and a form to add a command or a URL to Gentle Shell or a Claude profile, or remove one. | Configuration › Integrations › MCP servers |
| 🦜 | **Poly, the help assistant.** Ask how to do something in Polymate; it reads the docs and your setup and never changes anything. | Command palette › Poly |
| 🎤 | **Polydrive, hands free.** Talk, and it acts in your apps, web pages and Polymate, without its window open, showing your words as you say them and keeping a log of what it did. It asks before anything that can't be undone, and your voice never leaves the computer. | Command palette › Polydrive, or Ctrl+Alt+P on Windows |
| 🗂️ | **One workspace, several repositories.** Open a tab in any folder of the workspace; Changes, Branches and the footer follow that tab's repository. | Files sidebar › right-click a folder |
| 🖥️ | **Its own server and look.** `polymate-server` never shares state with an installed Gentle Shell Desktop, and the Matrix theme is the default. | Configuration › Remote access, Appearance |

Everything else, from agent tabs, workspaces and agents that keep working with the window closed (`polymate-server`, [docs/remote.md](docs/remote.md)) to generative UI, music and the in-app browser, comes from upstream: the [features guide](docs/features.md) describes it, [docs/upstream-README.md](docs/upstream-README.md) is the original README, and [docs/gentle-parity.md](docs/gentle-parity.md) lists what Gentle Shell does and which of it Claude Code tabs get. [FORK.md](FORK.md) lists every place the fork differs from upstream.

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
