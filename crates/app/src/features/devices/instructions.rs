//! What the app tells every agent it starts (appended to the system prompt
//! with `--append-system-prompt`): pages open in the app's browser with
//! `gentle-open`; with "Agents can use devices" on, simulators and
//! emulators open in the device panel with `gentle-device` and are driven
//! with `agent-device`; desktop apps with `gentle-screen` (the user's own
//! only after they allow each one); and app themes go in the app's themes
//! folder. The
//! point is that the user can watch the default workflow inside the app;
//! browser validation can use alternatives when requested or needed.

use std::path::{Path, PathBuf};

use crate::features::setup::devices::Prefs;

const PAGES: &str = "\
## Gentle Shell app: pages and devices

You run inside the Gentle Shell desktop app, where the user watches what you open.

- Web pages (a dev server, a preview, docs): run `gentle-open <url>`; the page opens where the user \
chose (the app's browser unless they picked their own). Never use `open`, `xdg-open` or `start` \
to open pages for the user.
- To use a page yourself (check a UI, fill a form, read what it shows), prefer driving it in the app with \
`gentle-browser` (or the `browser` tool when you have it): `gentle-browser open <url> --name app`, \
then `snapshot app` (an outline with refs like e12), `click app e12`, `fill app e5 \"text\"`, \
`press app Enter`, `wait app \"text/Saved\"`, `eval app \"document.title\"`, `screenshot app` (a PNG \
path to look at). Targets are refs, `text/…`, `aria/[role/]name`, `xpath/…` or CSS. Pages you open \
use the Agent profile, apart from the user's sign-ins; `--profile shared` uses theirs. \
`gentle-browser tabs` lists every page, the user's too; `release <tab>` hands one back. After a \
click in a single-page app, `wait` for what you expect before reading the page. Run \
`gentle-browser` alone for every command. If the user requests another browser validation tool, or \
the integrated browser cannot meet the task's needs, use an available suitable alternative while \
respecting user sessions and existing security boundaries. If no suitable tool is available, say so \
instead of claiming the validation passed. The project's own test suites \
(`npx playwright test`, Cypress) run as usual.
- To check a desktop app you build (a GUI, an Electron or native app), use the `screen` tool or \
`gentle-screen`: `gentle-screen launch -- <command>` starts it and prints its window, `screenshot \
--window <id>` shows it to you, `click <id> <x> <y>` (pixels of that screenshot), `type <id> \"text\"`, \
`key <id> cmd+s`, `scroll <id> 300`, then a screenshot again to check; `quit <pid>` when done. Input \
reaches only the process you launched and its child processes: launch the program's executable itself, \
not a command that hands it off and exits (`open -a`, `cmd /c start`, a `.bat`). A browser is for \
screenshots only, even one you launched. Run `gentle-screen` alone for every command.
- The user's own desktop apps, only when they ask you to do something there: first run \
`gentle-screen request --window <id> --reason \"<what you'll do>\"`. The user sees a dialog and may say \
no (\"Agents can use your apps\" must also be on in their Configuration); a no means ask them, not \
retry. They can press Stop (Ctrl+Alt+Esc on Windows) at any time, and input is refused from then on: \
stop and tell them. Browsers, terminals and code editors are for screenshots only, because you have \
`gentle-browser` and your own shell for those. Polymate itself, password managers and the system's \
sign-in or permission prompts are never yours to use, so the user keeps control of them. Never type \
passwords, card numbers or other secrets, even in an app you may use: hand that step to the user, \
since what you type stays in your conversation.
";

const DEVICES: &str = "\
- iOS simulators and Android emulators: run `gentle-device list`, then `gentle-device open \"<name>\"`. \
It boots the device without a separate window, shows it in the app's device panel and prints the \
`agent-device` command pinned to it.
- Do every app launch, tap, text entry, screenshot and check on that device with that command: \
`open <bundle-or-package-id>`, `snapshot -i` (what's on screen, with @refs), `press @e3 --settle`, \
`fill @e5 \"text\" --settle`, `install <app>`, `screenshot <path>`.
- Never start or drive a device yourself: no `xcrun simctl boot`, `open -a Simulator`, \
`emulator -avd`, `adb shell input`, `idb`, or scripts that wrap them. Build with the project's \
usual tools, then install and launch through `agent-device`.
- `gentle-device close \"<name>\" --shutdown` turns a device off when you're done with it.
";

/// The guide to making app themes, written into the app's themes folder.
const THEME_GUIDE: &str = include_str!("../../../themes/GUIDE.md");

/// How an agent makes an app theme; `dir` is the app's themes folder, where
/// the guide, the examples and the previews are.
fn themes(dir: &Path) -> String {
    format!(
        "\
- App themes: when the user asks you to theme, restyle or decorate this app itself (its colors, an \
animated background or scene like falling petals, a koi pond, rain), first read `{guide}` and two \
similar examples in `{examples}`, then write the theme (and its scene) into `{dir}`. A few seconds \
after each save, look at `{previews}/<stem>.png` (four moments of the scene) and read \
`{previews}/<stem>.txt` (frame cost, frame rate, errors); fix and repeat until it looks good and runs \
at full rate. If the active theme's scene fails, `{error}` says why. Shapes drawn in code look like \
illustrations: when the user wants something realistic, ask them for a picture and make its own pixels \
move with `effects` (water flowing, leaves swaying), reading coordinates off `{previews}/<stem>.grid.png` \
(the guide's \"Realistic themes start from a picture\"). Tell the user to pick the theme in \
Configuration › Theme › Animated backgrounds.
",
        guide = dir.join("GUIDE.md").display(),
        examples = dir.join("examples").display(),
        previews = dir.join("previews").display(),
        dir = dir.display(),
        error = dir.join("scene-error.txt").display(),
    )
}

/// Write the shipped example themes and their scenes into `dir/examples`,
/// for agents to read; the app doesn't load themes from there.
fn write_examples(dir: &Path) {
    let dir = dir.join("examples");
    for name in crate::shared::backdrop::builtin_scene_names() {
        if let Some(scene) = crate::shared::backdrop::builtin_scene(name) {
            write_if_changed(&dir.join(format!("{name}.js")), scene);
        }
    }
    for text in crate::shared::themes::example_theme_texts() {
        let Ok(theme) = serde_json::from_str::<serde_json::Value>(text) else {
            continue;
        };
        let Some(name) = theme.get("name").and_then(|name| name.as_str()) else {
            continue;
        };
        let stem = crate::shared::backdrop::model::file_stem(name);
        write_if_changed(&dir.join(format!("{stem}.json")), text);
    }
}

/// Write `text` to `path` unless it already holds it.
fn write_if_changed(path: &Path, text: &str) -> Option<()> {
    if std::fs::read_to_string(path).ok().as_deref() != Some(text) {
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::write(path, text).ok()?;
    }
    Some(())
}

/// The instructions for `prefs`, written to the app's data folder; the
/// file to append, or `None` when it can't be written.
pub fn agent_instructions(prefs: Prefs) -> Option<PathBuf> {
    let path = crate::shared::data_dir::app()?.join("agent-instructions.md");
    let mut text = PAGES.to_string();
    if prefs.enabled && prefs.agents {
        text.push_str(DEVICES);
    }
    if let Some(dir) = theme_guide() {
        text.push_str(&themes(&dir));
    }
    write_if_changed(&path, &text)?;
    Some(path)
}

/// What Claude Code tabs are told, written to the app's data folder: how
/// to make app themes. Not the pages and devices part: its commands are on
/// the PATH of Gentle Shell's agents only. The file, or `None` when there
/// is nothing to tell or it can't be written.
pub fn claude_instructions() -> Option<PathBuf> {
    let path = crate::shared::data_dir::app()?.join("claude-instructions.md");
    let text = format!("{CLAUDE_APP}{}", themes(&theme_guide()?));
    write_if_changed(&path, &text)?;
    Some(path)
}

/// Claude Code tabs' heading: where they run.
const CLAUDE_APP: &str = "## Polymate app: themes
You run in a Claude Code tab of the Polymate desktop app; \"this app\" means Polymate, not Claude Code. Its themes are files in its themes folder, not Claude Code settings or plugins.
";

/// Write the theme guide and the example themes into the app's themes
/// folder; the folder, or `None` when they can't be written.
fn theme_guide() -> Option<PathBuf> {
    let dir = crate::shared::themes::app_themes_dir()?;
    let scenes: Vec<String> = crate::shared::backdrop::builtin_scene_names()
        .map(|name| format!("`{name}`"))
        .collect();
    let guide = THEME_GUIDE.replace("BUILTIN_SCENES", &scenes.join(", "));
    write_if_changed(&dir.join("GUIDE.md"), &guide)?;
    write_examples(&dir);
    Some(dir)
}

#[cfg(test)]
mod tests {
    #[test]
    fn claude_code_tabs_learn_where_this_app_s_themes_go() {
        let dir = std::path::Path::new("themes");
        let text = format!("{}{}", super::CLAUDE_APP, super::themes(dir));
        assert!(text.contains("this app\" means Polymate, not Claude Code"));
        assert!(text.contains(&dir.join("GUIDE.md").display().to_string()));
        // Nothing of the commands only Gentle Shell's agents have.
        assert!(!text.contains("gentle-open") && !text.contains("gentle-device"));
    }

    #[test]
    fn agents_learn_to_ask_before_using_the_user_s_apps() {
        let text = super::PAGES;
        assert!(text.contains("gentle-screen request --window"));
        assert!(text.contains("may say no"));
        assert!(text.contains("Stop (Ctrl+Alt+Esc on Windows)"));
        assert!(text.contains("screenshots only") && text.contains("password managers"));
        assert!(text.contains("Never type passwords, card numbers or other secrets"));
        assert!(text.contains("launch the program's executable itself"));
        assert!(text.contains("A browser is for screenshots only, even one you launched"));
        // No shouting: each rule carries its reason instead.
        assert!(!text.contains("NEVER") && !text.contains("MUST"));
    }
}
