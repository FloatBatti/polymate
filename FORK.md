# Fork notes

Polymate is a fork of [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui) (MIT). It keeps the original app, adds Claude Code as an agent engine, and ships the poly kit in `kit/`: the Claude Code setup tool formerly published as [float-ai](https://github.com/FloatBatti/float-ai), merged with its history (`git subtree`).

Polymate is not affiliated with or endorsed by Gentleman Programming. The gentle-shell™ and gentle-pi™ names and logos are trademarks of Alan Buscaglia: this fork names Gentle Shell only where the app runs it, and uses its own name, icon and wordmark.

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
| Package, binary and data folder: `polymate`; app id `dev.floatbatti.polymate`; `POLYMATE_*` environment variables | `crates/app/Cargo.toml`, `crates/app/src/shared/data_dir.rs`, every `polymate` path |
| Window title, macOS menu and palette group: `polymate` | `crates/app/src/app/mod.rs`, `crates/app/src/features/palette/commands.rs` |
| Releases, changelog and About links: `FloatBatti/polymate` | `crates/app/src/features/app_update/`, `crates/app/src/features/settings/pages/about.rs`, `crates/app/src/features/settings/services/changelog.rs` |
| Banner art: Polymate's emblem (a point floating between code braces) and POLYMATE wordmark instead of the rose and the Gentle Shell wordmark | `crates/app/src/shared/banner.rs` |
| Icons, colors from Polymate's palette; `render.py` rasterizes them without macOS | `packaging/icons/` |
| Installers and packages | `packaging/`, `.github/workflows/release.yml` |
| Kit screen: Configuration › Agents › Kit, running `kit/poly.ps1 api` and its JSON events; the app finds the kit next to itself or above its build | `crates/core/src/kit.rs`, `crates/app/src/features/kit/`, `crates/app/src/features/settings/kit.rs`, the `settings.kit.*` texts |
| Contributing: one maintainer reviews and merges; no `/take` or `/solve` (the solvers list is gone) and CODEOWNERS names the maintainer | `CONTRIBUTING.md`, `.github/CODEOWNERS`, `docs/security.md` |
| Credits: Polymate's maintainer apart from the people who wrote the Gentle Shell desktop app | `CREDITS.md`, `scripts/credits.sh` |
| Workflows: no community automation (`solvers.yml`, `issue-claims.yml`); CI tests on macOS, Linux and Windows, and cache-warm warms every release target | `.github/workflows/`, `.github/zizmor.yml` |
| The app's own update check reads the fork's releases; a beta build follows the betas too | `crates/app/src/features/app_update/mod.rs`, `crates/app/src/features/settings/app.rs` |
| Look: the Matrix theme (phosphor greens over a code-rain scene) is the default, and the banner and icons are phosphor green | `crates/app/themes/examples/matrix.json`, `crates/app/themes/scenes/matrix.js`, `crates/app/src/shared/themes.rs` (`DEFAULT_THEME`, its terminal colors), `crates/app/src/shared/backdrop/mod.rs`, `crates/app/src/shared/banner.rs`, `packaging/icons/` |
| Remote access server: `polymate-server` (binary, crate, state folder, `POLYMATE_SERVER_*` variables, systemd unit, launchd label `dev.floatbatti.polymate.server`, Windows Run value), pairing links `polymate://pair?…`, install scripts and Web Push contact on `FloatBatti/polymate`, so it never shares a server with an installed Gentle Shell Desktop. Claude Code tabs start from the app, never in the server | `crates/server/`, `crates/app/src/features/remote/`, `crates/pi-rpc/src/remote/`, `crates/core/src/remote_machines.rs`, `packaging/server/`, `docs/remote.md` |
| README, LICENSE and this file | repository root |

## Upstream log

| Date | Upstream commit | Taken | Notes |
| --- | --- | --- | --- |
| 2026-12-06 | fe89bb50 | all | Fork point. |
| 2026-12-07 | 2b841e1d | all | Remote and phone access (its server renamed `polymate-server`), Rosefall themes; 16 files conflicted, kept both sides. |
| 2026-12-09 | 5363e013 | all | Remote terminals, Files and Git following a terminal's folder, sign-in on another machine, server repair (beta tags accepted), phone URLs; 26 files conflicted, kept both sides. New `gentle-shell-server` names renamed; `claude` stays out of paired devices' `hello`; another machine's Resume lists only its own sessions; the withheld Anthropic sign-in keeps its reason over the relay. |
