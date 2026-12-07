<div align="center">
  <img src="packaging/icons/icon-512.png" width="160" alt="batrix-ai's braces emblem">
</div>

<h1 align="center">batrix-ai</h1>

<p align="center"><strong>A desktop home for AI coding agents, with its own kit inside: set up and keep Claude Code in sync from the same window as your agents, terminals, files and previews.</strong></p>

batrix-ai is a fork of [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui), the native Rust + [GPUI](https://gpui.rs) desktop app for [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell). It keeps everything that app does, adds Claude Code as an agent engine, and ships the batrix kit (`kit/`, formerly float-ai), the Claude Code setup tool, with a screen inside the app. It is not affiliated with or endorsed by Gentleman Programming; see [FORK.md](FORK.md) for what differs from upstream and how upstream changes come in.

## What it adds

- **Claude Code as the engine** (`BATRIX_AI_ENGINE=claude`, while it replaces Gentle Shell): agent tabs run `claude -p` and the first-run screen asks for Claude Code, a signed-in Claude account and PowerShell 7 instead of Node.js, Go and Gentle Shell. Everything the app starts for Claude Code (agent tabs, the sign-in check, the setup terminal, the kit) uses the app's own Claude profile, `<data dir>/batrix-ai/profiles/default/` (`CLAUDE_CONFIG_DIR` and `BATRIX_STATE_DIR`): its own sign-in, skills, plugins, MCP servers, mods and conversations, so `~/.claude`, the terminal and Claude Code Desktop are left as they are. More profiles (say, one set up for Unity and another for Unreal) are made in Configuration › Agents › Claude profiles, each with its own sign-in, and every workspace picks the one its agents use from its menu (right-click it). With Claude Code as the engine, Providers and `/login` open Claude profiles, Configuration › General shows Claude Code (the `claude` the app runs, its version and the profiles folder), and the pages only Gentle Shell fills (where agents run, Gentle AI, Models, MCP servers, Gentle Tower, Gentle Shell updates) are hidden. Claude Code tabs get the same panels as Gentle Shell's (`gentle_ui`: kanban, diagrams, tables, forms, checklists, charts, review and the rest) through a small MCP server the app passes to each tab, which needs Node.js 22.6 or later, and their subagents show in the Helpers chip and the Agents panel, where Stop ends them.
- **The batrix kit in the app** (Configuration › Agents › Kit): choose your persona, verbosity, permissions, plugins, skills and subagent models, then install, check and update, with the output shown as it runs. The screen runs `kit/batrix.ps1 api` and reads its JSON events, so the app and the kit's terminal menu (`batrix`) always agree. The kit's own guide is [kit/README.md](kit/README.md).

Everything else, from agent tabs and workspaces to generative UI, music and the in-app browser, comes from upstream: the [features guide](docs/features.md) describes it, and [docs/upstream-README.md](docs/upstream-README.md) is the original README.

## Build from source

Needs Rust 1.88 or newer, Claude Code or Gentle Shell (with Node.js) for agent tabs, and PowerShell 7 for the kit ([requirements](docs/install.md#requirements)).

```bash
git clone https://github.com/FloatBatti/batrix-ai.git
cd batrix-ai
cargo run --release -- .
```

`.` opens the current folder as a workspace. `BATRIX_AI_DATA_DIR=<folder>` runs a separate copy with its own workspaces and settings.

## Icons

The icons are generated from the emblem in `crates/app/src/shared/banner.rs`: run `python packaging/icons/generate.py`, then `python packaging/icons/render.py` (needs Pillow) on any system, or `packaging/icons/generate.sh` on macOS.

<a id="license"></a>

## Credits and license

MIT, see [LICENSE](LICENSE). The original app is the work of the gentle-shell-gpui contributors listed in [CREDITS.md](CREDITS.md); the in-app About page shows the same list.

> **Trademark notice:** The gentle-shell™ and gentle-pi™ names and associated logos are trademarks of Alan Buscaglia. The MIT License applies to the code; it does not permit implying endorsement or official affiliation. See Gentle Shell's [TRADEMARKS.md](https://github.com/Gentleman-Programming/gentle-shell/blob/main/TRADEMARKS.md).
