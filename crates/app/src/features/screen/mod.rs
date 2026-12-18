//! `gentle-screen`: agents launching desktop apps, looking at their windows
//! and using them, as `gentle-browser` does for pages. The shim runs
//! `polymate --screen …`; this process does the work through the
//! OS (no running app needed) and prints a JSON answer. The ops and their
//! rules are `gentle_core::screen`; `cli` runs them; `native` is the OS:
//!
//! - `windows()`: on-screen app windows, frontmost first, in the units input
//!   uses (points on macOS, pixels on Windows and Linux), top-left origin.
//! - `capture_window(&Window)` / `capture_screen()`: PNG bytes, any scale
//!   (`cli` scales a window's to its size, so its pixels are click points).
//! - `parent(pid)`: a process's parent, for `may_drive`; `alive(pid)`.
//! - `input_ready()`: Ok, or why input can't be sent (a permission).
//! - `focus(&Window)`, then `click`, `type_text`, `key`, `scroll` with
//!   window-relative coordinates.
//! - `focused_is_password()`: whether the focused field takes a password,
//!   when the OS says (Windows' UI Automation; `None` elsewhere).
//!
//! The user's own apps: input reaches one only while the running app says
//! the user approved it (`access`, asked over the single-instance channel);
//! `hotkey` is the global key that stops it.

pub mod access;
pub mod cli;
mod hotkey;

/// The program a process runs: its executable and a name for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub path: String,
    pub name: String,
}

/// The program `pid` runs, or `None` when the system won't say (it ended,
/// or it belongs to another user or the system).
pub fn program(pid: u32) -> Option<Program> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let id = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[id]),
        ProcessRefreshKind::new().with_exe(UpdateKind::Always),
    );
    let exe = system.process(id)?.exe()?;
    let name = exe.file_stem()?.to_string_lossy().into_owned();
    Some(Program {
        path: real(exe),
        name,
    })
}

/// Polymate's own executable (the command runs the same one).
pub fn own_path() -> Option<String> {
    Some(real(&std::env::current_exe().ok()?))
}

/// `path` with links resolved (so the two sides compare), without the
/// `\\?\` prefix Windows' `canonicalize` adds.
fn real(path: &std::path::Path) -> String {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

/// The `screen` tool every agent loads (`gentle-screen.ts`), written into
/// the app's extensions folder with this executable's path in it.
pub fn install_extension() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let source = include_str!("gentle-screen.ts").replace(
        "__GENTLE_APP__",
        &serde_json::Value::from(exe.to_string_lossy()).to_string(),
    );
    let path = crate::shared::data_dir::app()?
        .join("extensions")
        .join("gentle-screen.ts");
    crate::features::genui::write_if_changed(&path, &source)?;
    Some(path)
}

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod native;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;
