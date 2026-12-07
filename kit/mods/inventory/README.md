# inventory

A Claude Code mod that lists everything you have installed, in a pane that works in the desktop app and the terminal.

- `/inventory` opens the pane, with three tabs: **Mods** (plugins with a hooks module), **Plugins** and **Skills** (from plugins and from `~/.claude/skills`). Mods being written under `~/.claude/dev-mods` show as `dev`.
- Rows show each item's version: the one in its manifest or `SKILL.md`, or the installed commit (`@abc1234`) for skills float-ai installed from their own repository.
- Pick a row to see its name, origin, version, description and folder.
- On the **Skills** tab, **Check for updates** asks each float-ai skill's repository for its newest commit (`git ls-remote`, nothing is downloaded) and marks the ones behind with `↑ update`. **Update** runs `float.ps1 skills <names>` in the float-ai checkout that installed them: the new commit is kept for this machine in `float.local.json`, and `manifest/skills.json` is left as it is. When the run fails, only the skills it did not update show the error. Nothing updates on its own.
- **Explain with Haiku** sends the item's README or `SKILL.md` (first 12 KB) to Haiku and shows a short explanation of what it does, how to use it and whether it costs tokens or uses the network. Each answer is cached per item and version, so asking again costs nothing.

Keys while the pane has focus: `m`, `p`, `s` switch tabs, `r` refreshes, `c` checks for updates, `u` updates, `[` and `]` page, `b` goes back, `e` explains, Esc returns to the prompt.

Option: `language` (default `Spanish`), the language explanations are written in.

Cost: listing reads local files only and calls no model. Checking for updates runs one `git ls-remote` per repository. Each explanation is one Haiku call on your Claude usage.
