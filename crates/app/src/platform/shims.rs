//! The small commands agents (and the user's terminal) get on PATH to reach
//! the running app: `gentle-open <url>` shows a page in the in-app browser,
//! `gentle-browser …` drives pages there, `gentle-device …` opens and lists
//! simulators and emulators in the device panel, `gentle-screen …` launches
//! desktop apps and looks at and uses their windows.
//!
//! They are generated shims next to the app, not more binaries: each runs
//! `polymate` with a flag (`--open-url`, `--browser`, `--device`,
//! `--screen`); all but `gentle-screen` hand the request to the running app
//! through the single-instance server.

use std::path::{Path, PathBuf};

/// A fallback only for local PTYs, never part of the agents' toolchain.
pub(crate) fn terminal_bin() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("terminal").join("bin"))
}

pub fn install() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Some(bin) = terminal_bin() {
        let name = if cfg!(windows) { "gsd.cmd" } else { "gsd" };
        let _ = super::gsd::write_terminal_shim(&bin.join(name), &exe);
    }

    // The following commands, unlike gsd, are on every agent child's PATH.
    let Some(dir) = shim_dir() else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for (name, flag) in [
        ("gentle-open", "--open-url"),
        ("gentle-browser", "--browser"),
        ("gentle-device", "--device"),
        ("gentle-screen", "--screen"),
    ] {
        for (file, body) in shims(&exe, name, flag) {
            let path = dir.join(file);
            if std::fs::read_to_string(&path).ok().as_deref() == Some(body.as_str()) {
                continue;
            }
            if std::fs::write(&path, &body).is_ok() {
                make_executable(&path);
            }
        }
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
}

/// Windows runs the `.cmd` shim as is, and Git Bash the script.
#[cfg(not(unix))]
fn make_executable(_: &Path) {}

fn shim_dir() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("toolchain").join("bin"))
}

/// The files that make `name` a command, each with its text.
#[cfg(unix)]
fn shims(exe: &Path, name: &str, flag: &str) -> Vec<(String, String)> {
    vec![(name.to_string(), script(&exe.to_string_lossy(), flag))]
}

/// The files that make `name` a command, each with its text: a `.cmd` for
/// cmd and PowerShell, and a script without extension for Git Bash, the
/// shell Claude Code and Gentle Shell run commands in: it finds no `.cmd` by
/// its bare name.
#[cfg(windows)]
fn shims(exe: &Path, name: &str, flag: &str) -> Vec<(String, String)> {
    let path = exe.to_string_lossy().replace('\\', "/");
    // Git Bash gives a native program `/help` as a path under its own
    // folder: what an agent types must arrive as it wrote it.
    let script = script(&path, flag).replacen(
        '\n',
        "\nexport MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'\n",
        1,
    );
    vec![command_file(exe, name, flag), (name.to_string(), script)]
}

/// A shell script that runs `exe` with `flag` and what it was given.
fn script(exe: &str, flag: &str) -> String {
    let exe = exe.replace('\'', "'\\''");
    format!("#!/bin/sh\nexec '{exe}' {flag} \"$@\"\n")
}

#[cfg(windows)]
fn command_file(exe: &Path, name: &str, flag: &str) -> (String, String) {
    // `%` would be expanded by cmd.exe; the exe path is the only place it can
    // appear here.
    let exe = exe.to_string_lossy().replace('%', "%%");
    (
        format!("{name}.cmd"),
        format!("@echo off\r\n\"{exe}\" {flag} %*\r\n"),
    )
}

#[cfg(test)]
mod tests {
    /// Each shell an agent may use finds a command by its name, and it gets
    /// its words whole.
    #[test]
    fn every_shell_finds_the_commands() {
        let exe = std::path::Path::new(if cfg!(windows) {
            r"C:\It's 100%\polymate.exe"
        } else {
            "/opt/it's/polymate"
        });
        let files = super::shims(exe, "gentle-screen", "--screen");
        let script = &files.iter().find(|(file, _)| file == "gentle-screen");
        let script = &script.expect("a script for sh and Git Bash").1;
        let path = if cfg!(windows) {
            r"C:/It'\''s 100%/polymate.exe"
        } else {
            r"/opt/it'\''s/polymate"
        };
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.ends_with(&format!("\nexec '{path}' --screen \"$@\"\n")));
        if cfg!(windows) {
            let file = files.iter().find(|(file, _)| file == "gentle-screen.cmd");
            let body = &file.expect("a command file for cmd and PowerShell").1;
            assert!(body.contains(r#""C:\It's 100%%\polymate.exe" --screen %*"#));
        }
        assert_eq!(files.len(), if cfg!(windows) { 2 } else { 1 });
    }

    /// Run by Git Bash, which rewrites what looks like a path.
    #[cfg(windows)]
    #[test]
    fn git_bash_gives_a_command_its_words_as_written() {
        let Some(git) = pi_rpc::find_program("git") else {
            return;
        };
        // `<Git>/cmd/git.exe` or `<Git>/mingw64/bin/git.exe`.
        let mut bash = git.ancestors().map(|dir| dir.join(r"bin\bash.exe"));
        let Some(bash) = bash.find(|bash| bash.is_file()) else {
            return;
        };
        let node = pi_rpc::find_program("node").expect("Node, which the checks need");
        let dir = std::env::temp_dir().join(format!("polymate-shim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let print = dir.join("print.js");
        std::fs::write(&print, "console.log(JSON.stringify(process.argv.slice(2)))").unwrap();
        let flag = format!("'{}'", print.display().to_string().replace('\\', "/"));
        let files = super::shims(&node, "gentle-test", &flag);
        let (file, body) = files.last().unwrap();
        std::fs::write(dir.join(file), body).unwrap();
        let said = std::process::Command::new(bash)
            .args(["-c", r#"./gentle-test type 7 /help 'a "b" c'"#])
            .current_dir(&dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let said = String::from_utf8_lossy(&said.stdout).into_owned();
        assert_eq!(said.trim(), r#"["type","7","/help","a \"b\" c"]"#);
    }
}
