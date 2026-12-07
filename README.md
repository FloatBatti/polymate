<div align="center">
  <img src="packaging/icons/icon-512.png" width="160" alt="float-ai-ui's braces emblem">
</div>

<h1 align="center">float-ai-ui</h1>

<p align="center"><strong>A desktop home for AI coding agents, with float-ai inside: set up and keep Claude Code in sync from the same window as your agents, terminals, files and previews.</strong></p>

float-ai-ui is a fork of [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui), the native Rust + [GPUI](https://gpui.rs) desktop app for [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell). It keeps everything that app does and adds [float-ai](https://github.com/FloatBatti/float-ai), the Claude Code setup tool, as a screen inside it. It is not affiliated with or endorsed by Gentleman Programming; see [FORK.md](FORK.md) for what differs from upstream and how upstream changes come in.

## What it adds

- **float-ai in the app** (Configuration › Agents › float-ai): choose your persona, verbosity, permissions, plugins, skills and subagent models, then install, check and update, with the output shown as it runs. The screen calls `float-ai api` and reads its JSON events, so the app and the terminal menu always agree.

Everything else, from agent tabs and workspaces to generative UI, music and the in-app browser, comes from upstream: the [features guide](docs/features.md) describes it, and [docs/upstream-README.md](docs/upstream-README.md) is the original README.

## Build from source

Needs Rust 1.88 or newer, Node.js, Gentle Shell for agent tabs, and [float-ai](https://github.com/FloatBatti/float-ai) with PowerShell 7 for its screen ([requirements](docs/install.md#requirements)).

```bash
git clone https://github.com/FloatBatti/float-ai-ui.git
cd float-ai-ui
cargo run --release -- .
```

`.` opens the current folder as a workspace. `FLOAT_AI_UI_DATA_DIR=<folder>` runs a separate copy with its own workspaces and settings.

## Icons

The icons are generated from the emblem in `crates/app/src/shared/banner.rs`: run `python packaging/icons/generate.py`, then `python packaging/icons/render.py` (needs Pillow) on any system, or `packaging/icons/generate.sh` on macOS.

<a id="license"></a>

## Credits and license

MIT, see [LICENSE](LICENSE). The original app is the work of the gentle-shell-gpui contributors listed in [CREDITS.md](CREDITS.md); the in-app About page shows the same list.

> **Trademark notice:** The gentle-shell™ and gentle-pi™ names and associated logos are trademarks of Alan Buscaglia. The MIT License applies to the code; it does not permit implying endorsement or official affiliation. See Gentle Shell's [TRADEMARKS.md](https://github.com/Gentleman-Programming/gentle-shell/blob/main/TRADEMARKS.md).
