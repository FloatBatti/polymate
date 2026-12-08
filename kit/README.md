# batrix

[![tests](https://img.shields.io/github/actions/workflow/status/FloatBatti/batrix-ai/tests.yml?branch=main&label=tests&logo=github)](https://github.com/FloatBatti/batrix-ai/actions/workflows/tests.yml)
[![license](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![PowerShell](https://img.shields.io/badge/PowerShell-7.5%2B-blue?logo=powershell&logoColor=white)](https://learn.microsoft.com/powershell/scripting/install/installing-powershell)

[Leer en castellano](README.es.md)

**A Claude Code setup you can carry around.** batrix keeps everything that makes Claude Code work the way you like (instructions, workflow, subagents, skills, plugins, MCP servers, settings) in one git repository, and puts it on any machine with one command.

It is plain files and one PowerShell script, for Claude Code only. With Gentle Shell installed it also runs Gentle AI's own installer, which Gentle Shell's package carries, and takes Gentle AI's Claude Code edition from it (see [Gentle Shell](#gentle-shell-the-apps-other-engine)). Inspired by [gentle-ai](https://github.com/Gentleman-Programming/gentle-ai), with which it is not affiliated; see [NOTICE](NOTICE) for the material it reuses.

## What you get

- **A workflow in `CLAUDE.md`.** Gentle AI's rules, as its installer writes them for Claude Code (with Gentle Shell installed), then batrix's own. With them, ODD sizes each task, tracks large ones in a feature document, works test first and ends every change with a Risk line. When a change touches something risky (data, security, contracts others use, concurrency, delivery), Gentle AI's receipt-driven review checks it before you ship.
- **Subagents with the model you choose.** Gentle Shell's explorer, worker and verifier for ODD, Gentle AI's review lenses and refuter, and the Judgment Day judges and fixer. Pick a preset (balanced, performance, economy) or a model and effort per agent from the menu.
- **Your skills and plugins, reproducible.** Skills written here are kept in the repository. Third-party skills install from their own repositories at a pinned commit, so they only change when you update them. Plugins and marketplaces are listed in a manifest.
- **Backups and a dry run.** Nothing is overwritten without a copy first, and every change can be previewed. batrix keeps its 10 newest backups and the first one, from its first run: the files that run changed, as they were before.

## How the workflow works: ODD and RDD

Both ideas come from [gentle-ai](https://github.com/Gentleman-Programming/gentle-ai), created by Alan Buscaglia ([Gentleman Programming](https://github.com/Gentleman-Programming)). batrix takes his workflow from Gentle AI's installer, the rules it writes into `CLAUDE.md` for Claude Code, and adds its own after them; it copies his agents from Gentle Shell. Without the installer, `CLAUDE.md` gets only batrix's rules.

### ODD: Organic Driven Development

ODD is how the agent handles every request, without you asking for a workflow or a plan. It replaced gentle-ai's earlier Spec Driven Development (SDD), which ran the same planning phases for a one-line fix as for a new feature. With ODD the effort matches the request:

1. **Authorize.** Decide whether the request asks for a change. Questions, explanations, reviews and plans stay read-only.
2. **Explore.** Read the code and requirements the decision needs, and no more.
3. **Resolve uncertainty.** Ask one question only for a real product decision, then wait for the answer.
4. **Size.** A task is small when it is understood, touches nothing risky, and could be finished from the request and `git diff` alone. Otherwise it is large. Counts of files, tests or commands never decide it.
5. **Track, for large tasks only.** Before the first change, write `odd/tasks/<feature>.md`: your exact words as numbered specs, one line per task, and a log of decisions. A copy goes to Engram memory, so the work can resume in another session.
6. **Implement.** Test first when a test fits: one failing test per rule you asked for, one test per existing command the change touches, and the output of those commands compared before and after the change. Large tasks are committed in units of about 400 changed lines on a feature branch.
7. **Close.** Report what was verified, every check that failed or was skipped, the next step, and a Risk line that names what could go wrong.

### RDD: Receipt-Driven Development

RDD is gentle-ai's review of a finished change. It freezes the exact change before anyone reads it, chooses how deep to look from the change's risk, allows one bounded correction, and never commits, pushes or opens a pull request for you. Gentle AI's own program, `gentle-ai`, runs it, and with Gentle Shell installed batrix gives Claude Code its rules, agents and hooks (see [Gentle Shell](#gentle-shell-the-apps-other-engine)):

- **When:** Gentle AI's rules have the agent assess each finished change (`gentle-ai review assess`); a high-risk one is reviewed once you agree. `/rdd disable` turns the review off, `/rdd enable` turns it back on and `/rdd` says whether it is on (`gentle-ai review mode`).
- **How:** `gentle-ai` freezes the change, runs a fresh Claude Code reviewer without tools for each lens it picks (risk, resilience, readability, reliability), a refuter for severe findings and a validator for the one correction, and keeps its receipts in the repository's `.git/gentle-ai`. Its hooks check the review when a session starts and when a turn ends.
- **Result:** approved, correction required or escalated. It is information, not permission: commit, push and merge stay your decision.

The **Judgment Day** skill stays for a review you ask for by name: two blind judges read a frozen copy of the change, and only severe problems are fixed, after asking you.

## Gentle Shell, the app's other engine

batrix-ai runs Claude Code and Gentle Shell, and both should know the same skills and agents. When the app runs `install`, it names Gentle Shell's package and its agent folder (`BATRIX_GENTLE_PACKAGE`, `BATRIX_GENTLE_DIR`):

- Gentle AI's installer, `gentle-ai`, which the package carries under `.gentle-ai/v<version>/` (or the one `BATRIX_GENTLE_AI` names), runs for its Claude Code edition (`install --agent claude-code --components persona,skills`) in a staging folder with a HOME of its own, never in your Claude Code folder, with its telemetry (`DO_NOT_TRACK=1`) and self-update off, and stopped if it has not finished after 120 seconds (`BATRIX_GENTLE_AI_TIMEOUT` sets other seconds). batrix takes from it Gentle AI's part of `CLAUDE.md`, inside batrix's section and above batrix's own rules; the skills and agents it writes (`installer` in `manifest/gentle.json`: judgment-day, the review lenses and refuter, go-testing, skill-registry and more), as it wrote them, with the model you chose; and its hooks, but the telemetry ones, each calling by its quoted full path a copy of the `gentle-ai` that ran, which install keeps at `~/.claude/batrix/bin/gentle-ai` with the installer's extension when it is only letters and digits (`.exe`, `.cmd` and so on), written whole through a temporary file and again only when the installer changes (until a first copy can be written, the hooks call the installer itself, and install says so), so the hooks keep working when Gentle Shell replaces its `.gentle-ai/v<version>/` folder; `doctor` says when a Gentle AI hook's program is not there, or when the hooks call the installer because the copy is not there, and `export` leaves out the hooks that name the copy or the installer by its path on this machine, while a hook of yours that calls `gentle-ai` by name stays (install leaves it out only when it runs what one of Gentle AI's own hooks already runs for the same event, so it does not run twice). `settings.json` also gets `DO_NOT_TRACK=1` and `GENTLE_AI_NO_SELF_UPDATE=1` in `env`, so what Claude Code runs of it sends no telemetry and does not update itself either. Your permission mode, output style, MCP servers and the rest of `settings.json` stay batrix's. The app puts that `gentle-ai` first on each Claude Code tab's PATH, since Gentle AI's rules and `/rdd` call it by name. A run is kept while the scope, the workflow choice, the persona and the installer stay the same; changing one in the menu runs it again. When the package has none, it fails, it is stopped or it writes what batrix cannot read, `install` and `doctor` say so, `CLAUDE.md` gets only batrix's rules, and the package gives what it has. Only for the whole machine, not a project.
- Gentle Shell's own version of branch-pr, chained-pr, cognitive-doc-design, comment-writer, design, gentle-ui-design, issue-creation, judgment-day, skill-creator, skill-improver, tui-design and work-unit-commits (those the installer does not write), the doc they link, its workflow agents (gentle-ai-explore, gentle-ai-verify, gentle-ai-worker) and its Judgment Day agents (when the installer does not write them) go to Claude Code. The agents get Claude Code's tool names, in their frontmatter and in their text, the CodeGraph and Engram tools of the MCP servers batrix installs, and the model and effort you chose; one whose text still names a tool Claude Code lacks gets a warning. The verifier runs two helpers of the package, which install names in `settings.json` (`env`: `GENTLE_PI_VERIFIER_PREPARER`, `GENTLE_PI_VERIFIER_PROBE_RUNNER`; in a project, `settings.local.json`), as Gentle Shell does for it; `doctor` checks that they name files that are there, even when run from a terminal. The workflow agents replace batrix's older odd-explorer, odd-verify and odd-worker: `install` deletes those after a backup, and a model you chose for one moves to its replacement. The list is `manifest/gentle.json`. A file you add inside one of those skill folders stays: `install` names it and deletes it only with `-Prune`, after a backup.
- The catalog skills and the MCP servers go to Gentle Shell too, except engram, which Gentle Shell brings itself; a server it already lists stays as it is. Updating a catalog skill updates Gentle Shell's copy too.

Without Gentle Shell nothing is copied: what an earlier install copied stays, and `install` and `doctor` name what is missing.

## Get started

batrix ships inside the [batrix-ai](https://github.com/FloatBatti/batrix-ai) repository, in its `kit/` folder; that repository is private, so the one-line installers below need access to it.

You need [Claude Code](https://code.claude.com/docs/en/setup). The installer checks for git and PowerShell 7.5 or later and offers to install them on Windows.

**Windows**: run this in PowerShell, or download [`install.cmd`](install.cmd) and double-click it:

```powershell
irm https://raw.githubusercontent.com/FloatBatti/batrix-ai/main/kit/install.ps1 | iex
```

**macOS and Linux:**

```bash
curl -fsSL https://raw.githubusercontent.com/FloatBatti/batrix-ai/main/kit/install.sh | bash
```

The installer clones batrix-ai into `~/batrix` (set `BATRIX_HOME` to choose another folder), adds a `batrix` command to your PATH and opens the menu. Run it again at any time to update. To do it by hand instead:

```powershell
git clone https://github.com/FloatBatti/batrix-ai
cd batrix-ai/kit
./batrix.ps1
```

Every install adds the `batrix` command to your PATH when it is missing, however you got batrix.

`batrix` opens the menu from any folder. The menus are in English or Spanish: the first time, you pick one, and **Language / Idioma** in the menu changes it. The console draws in true color; set `NO_COLOR=1` for plain text. **Set up** walks you through nine steps with the arrow keys, space and enter:

1. **Where:** globally, for every project on this machine (`~/.claude`), or for the project in the current folder only (its `.claude` folder and `.mcp.json`, which you can commit so your team gets the same setup).
2. **Persona:** Gentleman (warm mentor, Rioplatense Spanish), Neutral (same mentor, neutral voice) or none.
3. **Responses:** concise (no preamble, no recaps), normal or detailed.
4. **Components:** the workflow, the themes, and each MCP server (Engram memory, CodeGraph, Context7...).
5. **Permissions:** ask before running tools, or run them without asking.
6. **Plugins** to install.
7. **Skills** to install.
8. **Subagent models:** a preset (balanced, performance, economy) or a model and effort per agent. Each screen explains what the agent does, so you know where a strong model pays off.
9. **Summary:** install now, preview what would change, or save the choices only.

Your choices are saved in `float.local.json` (for a project, in its `.claude/float.local.json`). Without that file, `install` installs everything in the repository. Restart Claude Code after installing.

**Your own rules in `CLAUDE.md` are safe.** batrix keeps its rules between `<!-- float:start -->` and `<!-- float:end -->` and only ever replaces that section; write your own rules outside it. If you already had a `CLAUDE.md`, the first install puts batrix's section on top and leaves your text below it (a copy of the file goes to the backups too). `doctor` and `export` look only at batrix's section, so your rules never reach the repository.

A project setup leaves out what Claude Code reads only from your user folder (themes and plugin options) and personal preferences such as your default model. Its `.claude/settings.json` is meant to be committed, so it holds only what is safe to share (permissions without the permission mode, hooks, and plugins from GitHub or git marketplaces). Your output style, permission mode and plugins from local-folder marketplaces go to `.claude/settings.local.json`, which Claude Code keeps out of git (batrix also adds it and `.claude/float.local.json` to the repository's `.git/info/exclude` when they are not ignored yet; your `.gitignore` is never edited). In `settings.local.json` batrix only owns `permissions.defaultMode`: your own allow/deny entries stay. Your home folder is never treated as a project: open batrix inside a project folder to set one up.

This repository is also my own setup: fork it to change the defaults, the catalog of plugins and skills, or the workflow itself.

## Commands

| Command | What it does |
| --- | --- |
| `batrix` or `./batrix.ps1` | Opens the menu: set up, change models, update batrix, its tools or its skills, remove what it does not manage, check, list, see the backups and optimize your `CLAUDE.md`, switch between global and this project. Its header shows batrix's branch and commit, the scope, and whether batrix is up to date; a ★ marks batrix, the tools or the skills when something newer exists, from a check the menu runs in the background (`check-updates`). |
| `batrix setup` | Goes straight to the nine setup steps. |
| `batrix upgrade` | Updates batrix (`git pull`) and reinstalls it with your choices. Also in the menu as **Update batrix**. |
| `./batrix.ps1 models` | Changes the subagents' models: a preset, or a model and effort per agent. |
| `./batrix.ps1 install` | Makes this machine match your choices, without the menu. Backs up every file it replaces under `~/.claude/backups/`, keeping the 10 newest batrix backups there and the first one. It points out the plugins, MCP servers and skills it installed that the repository no longer lists (`doctor` counts them as differences). `-DryRun` previews it, `-Prune` also deletes managed files the repository no longer has and removes those plugins, servers and skills, after a backup, `-SkipPlugins` leaves plugins alone. In a terminal, install draws one live screen (a bar with the percentage, each section with its state, the last lines of what it did) and ends with a box that counts what changed, lists every warning and says where the backups and the full log are (`~/.claude/batrix-install.log`, readable only by you; MCP secrets are masked there and on screen); when its output goes to a file or another program it prints the plain listing instead, and `BATRIX_PLAIN=1` always does. Skill folders batrix did not install, such as your own, are never pruned: `batrix extras` lists the ones that hold a `SKILL.md`, and leaves folders without one alone. If a skill or plugin that `-Prune` removes cannot be removed, install says why, goes on with the rest and exits 1. |
| `batrix backups` | Lists batrix's backup folders, newest first, with the full path of every `.md` file each holds (`CLAUDE.md`, output styles, agents, skills), and marks the first one, which is always kept. Also in the menu under **CLAUDE.md and backups**. |
| `batrix optimize` | Asks Claude (`claude -p`) to say your own part of `CLAUDE.md` in fewer words and to name the rules in it that contradict batrix's. **It uses your Claude account's usage**, and says so before it calls Claude. It shows the changes in order and replaces your part only if you answer `y`, after a backup; batrix's section is never changed. Claude runs with no tools and no MCP servers, so it can only answer. `-DryRun` calls nothing. Also in the menu under **CLAUDE.md and backups**. |
| `./batrix.ps1 doctor` | Reports what differs between your choices and this machine: files, settings, MCP servers, subagent models, plugins, missing tools. Changes nothing. |
| `./batrix.ps1 export` | Brings this machine's changes back into the repository; your personal choices (persona, response length, permissions mode, models, deselected items) stay out of it. Review with `git diff` and commit. |
| `./batrix.ps1 list` | Lists everything batrix manages and whether it is installed here. |
| `batrix tools` | Shows the version of each program the setup uses (Claude Code, CodeGraph, Engram, git, Node.js) and whether a newer one exists. `batrix tools codegraph` updates it. Also in the menu as **Update tools**, where you mark which ones to update. |
| `batrix skills` | Shows each selected third-party skill: the commit installed and whether its repository has a newer one. `batrix skills archify` installs the newest commit for this machine only: it is kept in `float.local.json`, so `manifest/skills.json` and your batrix folder stay clean, until batrix pins another commit. Also in the menu as **Update skills**. |
| `batrix extras` | Lists the plugins, MCP servers and skills (folders with a `SKILL.md`) on this machine that batrix does not manage (they still use context in every session). `batrix extras higgsfield skill:my-skill` removes those: plugins are uninstalled keeping their data, MCP servers removed after a backup of their file, skill folders moved to the backups. A removed one is also dropped from batrix's record of what it installed, so a folder you later make with that name is yours and never pruned. A name in two kinds needs its kind (`mcp:`, `plugin:`, `skill:`), counting what batrix manages; names that differ only in case need the exact one, and when batrix manages that name (in the kind typed, or in any kind if none is), the extra goes only by its own exact name. Folders in `batrix.json`'s `exclude` list and the app's synced skills are never listed. `doctor` shows them too, without counting them as differences. Also in the menu as **Remove extras**, where nothing is marked until you mark it. |
| `./batrix.ps1 update` | For batrix maintainers: moves the pinned commits in `manifest/skills.json` to each repository's newest one and installs them. Review with `git diff` and commit. |
| `batrix check-updates` | Saves which of batrix, its tools and the selected skills have something newer, in `batrix.cache.json`. The menu runs it in the background when the saved answer is older than 6 hours, so you rarely need it by hand. `-Offline` asks only the skills' repositories; `BATRIX_NO_UPDATE_CHECK=1` keeps the menu from running it. |
| `batrix api state` / `batrix api save` | For programs that drive batrix, such as a desktop app. `api state` prints the current choices, every option (personas, verbosity, permissions, components, plugins, skills, model presets, models, efforts) and the saved update check as JSON. Each skill says its `kind` (`repository`, it comes with batrix; `catalog`, an extra) and where it is `installed`: `claude` and `gentle`, each `ok`, `outdated`, `untracked` (a folder batrix did not install), `missing`, `builtin` (it comes with Gentle Shell) or `null` where batrix does not put it (Gentle Shell not found, a project scope). `api save <file>`, or JSON on stdin, validates the choices, merges them over the current ones and saves them to `float.local.json`; it prints `{"saved":true,"path":…}`, or `{"error":…}` with exit 1 when a value is unknown. With `BATRIX_EVENTS=json`, `install`, `doctor` and the other actions print one JSON event per line, `{"type":…,"text":…}`, with types `section`, `step`, `ok`, `warn`, `drift`, `note`, `say`, `output`, `update`, `done` and `error`, instead of colored text. |
| `./batrix.ps1 link` | Adds the `batrix` command to your PATH. Every install already does it when the command is missing. Exits with 3 when the command was written but its folder is not on your PATH, and prints the line to add. |
| `-Project <folder>` | Makes `setup`, `models`, `install`, `doctor`, `list`, `skills` and `extras` work on one project instead of the whole machine, for example `batrix install -Project .` |
| `/refine <draft>` | Inside Claude Code: rewrites a rough draft into a clear, structured prompt and puts it in the prompt box for you to review. The **✦ Refine prompt** button above the box does the same with what you typed; **Undo** puts your draft back. |

## How it is laid out

| Path | Holds |
| --- | --- |
| `claude/` | Files copied into `~/.claude`: batrix's own rules for `CLAUDE.md`, output styles, themes, the `/rdd` command and the skills maintained here (the subagents come from Gentle Shell and Gentle AI's installer). Of `commands`, batrix manages only `rdd.md`: your own commands there are never named, pruned or exported. `export` takes back only batrix's own rules from `CLAUDE.md`, never Gentle AI's part, and leaves alone the repository's files under `claude/` that no `claudeFiles` entry covers (such as other `commands`) |
| `manifest/settings.json` | Permissions, hooks, output style, plugins, marketplaces and plugin options. `export` never brings Gentle AI's hooks here (they come from its installer on every install, with this machine's path) |
| `manifest/models.json` | Model presets for the subagents, and what each subagent does |
| `manifest/mcp.json` | MCP servers. Secrets are never stored: `env` and `headers` values are kept as `{{SECRET}}` |
| `manifest/skills.json` | Third-party skills: repository, folder and pinned commit |
| `manifest/clones.json` | Marketplaces kept as local git clones |
| `manifest/tools.json` | Programs the setup expects: how to read their version, where the newest one is published and how to update them |
| `install.ps1`, `install.sh`, `install.cmd` | The one-step installers |
| `locales/` | Menu translations: `es.json` maps each English text to Spanish |
| `tests/` | The Pester tests for `batrix.ps1`, and `Compare-Output.ps1` |
| `batrix.json` | Which files and settings batrix manages, and the descriptions the menu shows |
| `batrix.cache.json` | The last update check (`check-updates`). Any update from the menu or the command line clears it, even one that fails partway, since something may have changed; only an upgrade whose pull cannot run keeps it. The menu then checks again. Not committed |
| `float.local.json` | Your choices from the menu, and the plugins, MCP servers and skills batrix installed (`installed`; the first record also counts the ones the repository asks for that were already here). Not committed |

Settings are merged, not replaced: batrix only touches the keys listed in `batrix.json`, and keeps plugins and marketplaces the machine has beyond the repository's. Paths are stored as `{{HOME}}` and `{{WORKSPACE}}`, so the repository works under any user name and folder.

batrix does not manage credentials, logins, session history, or the contents of a project's `settings.local.json` beyond what is described above.

## Tests

The tests run `batrix.ps1` in a sandbox: a copy of the repository, a fake Claude Code home and a stand-in for the `claude` command, with a local git repository as the source of a catalog skill. They never use the network or touch your own setup. They need [Pester](https://pester.dev) 5.5 or newer:

```powershell
Install-Module Pester -Scope CurrentUser -MinimumVersion 5.5.0
```

```powershell
Invoke-Pester tests
```

GitHub Actions runs them on every push to `main` and on every pull request, on Windows, Ubuntu and macOS (`.github/workflows/tests.yml`).

To check that a change leaves the existing commands as they were, `tests/Compare-Output.ps1` runs them at a base commit and in your working tree, each in its own sandbox, and prints what differs. It exits 1 when something does:

```powershell
./tests/Compare-Output.ps1 -Base main
```

## License

batrix is released under the [MIT License](LICENSE). It includes third-party material under its own licenses, listed in [NOTICE](NOTICE).
