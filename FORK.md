# Fork notes

batrix-ai is a fork of [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui) (MIT). It keeps the original app, adds Claude Code as an agent engine, and ships the batrix kit in `kit/`: the Claude Code setup tool formerly published as [float-ai](https://github.com/FloatBatti/float-ai), merged with its history (`git subtree`).

batrix-ai is not affiliated with or endorsed by Gentleman Programming. The gentle-shell™ and gentle-pi™ names and logos are trademarks of Alan Buscaglia: this fork names Gentle Shell only where the app runs it, and uses its own name, icon and wordmark.

## Bringing in upstream changes

The `upstream` remote points to the original repository, with pushing disabled.

```bash
git fetch upstream
git checkout -b sync/upstream-YYYY-MM-DD main
git merge upstream/main        # merge, never rebase: the fork's history stays intact
```

Read what upstream changed (`git log main..upstream/main`), decide what to keep, resolve conflicts, build and run the tests, then merge the branch into `main` and add a row to the log below.

## What the fork changes

These spots differ from upstream on purpose, so a merge may conflict there:

| What | Where |
| --- | --- |
| Package, binary and data folder: `batrix-ai`; app id `dev.floatbatti.batrix-ai`; `BATRIX_AI_*` environment variables | `crates/app/Cargo.toml`, `crates/app/src/shared/data_dir.rs`, every `batrix-ai` path |
| Window title, macOS menu and palette group: `batrix-ai` | `crates/app/src/app/mod.rs`, `crates/app/src/features/palette/commands.rs` |
| Releases, changelog and About links: `FloatBatti/batrix-ai` | `crates/app/src/features/app_update/`, `crates/app/src/features/settings/pages/about.rs`, `crates/app/src/features/settings/services/changelog.rs` |
| Banner art: batrix-ai's emblem (a point floating between code braces) and BATRIX-AI wordmark instead of the rose and the Gentle Shell wordmark | `crates/app/src/shared/banner.rs` |
| Icons, colors from batrix-ai's palette; `render.py` rasterizes them without macOS | `packaging/icons/` |
| Installers and packages | `packaging/`, `.github/workflows/release.yml` |
| Kit screen: Configuration › Agents › Kit, running `kit/batrix.ps1 api` and its JSON events; the app finds the kit next to itself or above its build | `crates/core/src/kit.rs`, `crates/app/src/features/kit/`, `crates/app/src/features/settings/kit.rs`, the `settings.kit.*` texts |
| Workflows: no community automation (`solvers.yml`, `issue-claims.yml`); CI and cache-warm on Windows only, to spend fewer Actions minutes in a private repository | `.github/workflows/`, `.github/zizmor.yml` |
| The app's own update check is off (`CHECKS_ON`) until the fork publishes public releases | `crates/app/src/features/app_update/mod.rs`, `crates/app/src/features/settings/app.rs` |
| Look: the Matrix theme (phosphor greens over a code-rain scene) is the default, and the banner and icons are phosphor green | `crates/app/themes/examples/matrix.json`, `crates/app/themes/scenes/matrix.js`, `crates/app/src/shared/themes.rs` (`DEFAULT_THEME`, its terminal colors), `crates/app/src/shared/backdrop/mod.rs`, `crates/app/src/shared/banner.rs`, `packaging/icons/` |
| Remote access server: `batrix-ai-server` (binary, crate, state folder, `BATRIX_AI_SERVER_*` variables, systemd unit, launchd label `dev.floatbatti.batrix-ai.server`, Windows Run value), pairing links `batrix-ai://pair?…`, install scripts and Web Push contact on `FloatBatti/batrix-ai`, so it never shares a server with an installed Gentle Shell Desktop. Claude Code tabs start from the app, never in the server | `crates/server/`, `crates/app/src/features/remote/`, `crates/pi-rpc/src/remote/`, `crates/core/src/remote_machines.rs`, `packaging/server/`, `docs/remote.md` |
| README, LICENSE and this file | repository root |

## Upstream log

| Date | Upstream commit | Taken | Notes |
| --- | --- | --- | --- |
| 2026-12-06 | fe89bb50 | all | Fork point. |
| 2026-12-07 | 2b841e1d | all | Remote and phone access (its server renamed `batrix-ai-server`), Rosefall themes; 16 files conflicted, kept both sides. |
