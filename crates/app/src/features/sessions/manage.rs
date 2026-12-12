//! Renaming and deleting a saved session from the browser, as Pi's own
//! session picker does it (`gentle_core::sessions::manage` holds the rules):
//! a rename appends Pi's `session_info` entry to the file, or goes through
//! `set_session_name` when a tab here runs that session; a delete moves the
//! file to the system's trash once no tab shows it and no Gentle Shell runs
//! it. A Claude Code conversation is only deleted here (Claude Code names
//! its own); [`super::delete`] holds what both deletes share. The file work
//! runs off the UI thread.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::sessions::SessionSummary;
use gentle_core::sessions::manage::{self, DeleteBlocker, Publisher};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use super::delete::{self, DeleteError, Saved, Trash};
use super::discovery::find_session;
use super::view::{Row, Target, same_file};
use super::{Listing, Renaming, RowKey, SessionsEvent, SessionsView};
use crate::features::claude_profile::Profile;
use crate::features::session::InUse;
use crate::shared::language;

/// Why a name could not be written.
#[derive(Debug)]
pub(super) enum RenameError {
    /// The file does not start with a session header.
    NotASession,
    /// Its Gentle Shell kept writing to it while the name was placed.
    Busy,
    Io(io::Error),
}

impl From<io::Error> for RenameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// An entry id like Pi's (`randomUUID().slice(0, 8)`): 8 hex characters.
fn short_id() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    format!("{:08x}", hasher.finish() as u32)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Name the session in `path` (an already cleaned name) by appending Pi's
/// `session_info` entry. The entry hangs under the file's last entry, so the
/// file is read again if it grew before the write (its Gentle Shell wrote a
/// message meanwhile). The file is opened for appending only: one that
/// vanished is not created again. Blocking: call off the UI thread.
pub(super) fn append_name(path: &Path, name: &str) -> Result<(), RenameError> {
    for _ in 0..3 {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let ends_with_newline = len == 0 || {
            let mut last = [0u8; 1];
            file.seek(SeekFrom::Start(len - 1))?;
            file.read_exact(&mut last)?;
            file.rewind()?;
            last[0] == b'\n'
        };
        let lines = BufReader::new(file.take(len))
            .split(b'\n')
            .map_while(Result::ok)
            .map(|line| {
                String::from_utf8(line)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
            });
        let timestamp = gentle_core::usage::time::format_iso_ms(now_ms());
        let entry =
            manage::session_info_append(lines, ends_with_newline, name, &timestamp, short_id)
                .map_err(|_| RenameError::NotASession)?;
        let mut out = OpenOptions::new().append(true).open(path)?;
        if out.metadata()?.len() != len {
            continue;
        }
        out.write_all(entry.as_bytes())?;
        return Ok(());
    }
    Err(RenameError::Busy)
}

/// Whether `pid` is a process of this computer that still runs.
pub(super) fn process_exists(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    system.process(pid).is_some()
}

/// Who says in the files of `dir` (one `*.json` per process) that it runs a
/// session, as `publisher` reads one file: the live Gentle Shells' desktop
/// snapshots (`<agent>/desktop/sessions`), one per Gentle Shell in a terminal
/// or in an app, or Claude Code's processes (`<config>/sessions`).
pub(super) fn publishers(
    dir: &Path,
    publisher: impl Fn(&str) -> Option<Publisher>,
) -> Vec<Publisher> {
    /// Gentle Shell's own bound for a snapshot it would sweep.
    const MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter(|path| {
            std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_SNAPSHOT_BYTES)
        })
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|text| publisher(&text))
        .collect()
}

/// Whether one of `open` is the conversation file `path`.
pub(super) fn shown(open: &[InUse], path: &Path) -> bool {
    open.iter()
        .any(|used| matches!(used, InUse::File(file) if same_file(file, path)))
}

/// What stops `session` from being deleted now: a tab of this window that
/// shows it (`open`, what the tabs use), or a Gentle Shell that
/// runs it. A snapshot's pid proves its Gentle Shell gone only when agents
/// run on this computer (`local_pids`): a WSL distro's or a VM's pids are
/// not this computer's. Blocking: call off the UI thread.
pub(super) fn delete_blocker(
    session: &SessionSummary,
    open: &[InUse],
    agent: &Path,
    local_pids: bool,
) -> Option<DeleteBlocker> {
    let open_in_tab = shown(open, &session.path);
    let running = publishers(&agent.join("desktop").join("sessions"), |text| {
        manage::feed_publisher(text, &session.id)
    });
    manage::delete_blocker(open_in_tab, &running, |pid| {
        local_pids && !process_exists(pid)
    })
}

/// Move `session`'s file to `trash`, checking the guard again right
/// before. Blocking: call off the UI thread.
pub(super) fn trash_session(
    session: &SessionSummary,
    open: &[InUse],
    agent: &Path,
    local_pids: bool,
    trash: &Trash,
) -> Result<(), DeleteError> {
    if let Some(blocker) = delete_blocker(session, open, agent, local_pids) {
        return Err(DeleteError::Blocked(blocker));
    }
    trash(&session.path).map_err(DeleteError::Trash)
}

/// The listed session's file: its own for a file row, found by id for one
/// Gentle Shell listed. Blocking: call off the UI thread.
fn locate(target: Target, agent: &Path) -> Option<SessionSummary> {
    match target {
        Target::File(session) => Some(*session),
        Target::Shell(entry) => find_session(agent, &entry.id),
        // Claude Code's conversations are not renamed here.
        Target::Claude(_) => None,
    }
}

/// What deleting the listed `target` deletes; `None` when its file is gone.
/// A Claude Code conversation is the listed `profile`'s. Blocking: call off
/// the UI thread.
fn saved(target: Target, agent: &Path, profile: Option<Profile>) -> Option<Saved> {
    let saved = match target {
        Target::Claude(conversation) => Saved::claude_in(profile?, &conversation.path)?,
        target => return locate(target, agent).map(|session| Saved::Gentle(Box::new(session))),
    };
    saved.exists().then_some(saved)
}

/// Whether agents run on this computer, where a snapshot's pid can be
/// looked up.
pub(super) fn local_pids() -> bool {
    crate::features::backend::saved() == gentle_core::backend::Backend::Local
}

impl SessionsView {
    /// Whether this is another machine's tab, whose sessions are files on
    /// that machine: renaming or deleting one would look for it on this
    /// computer. It says so, naming the machine.
    fn refuse_remote_manage(&mut self, cx: &mut Context<Self>) -> bool {
        if self.machine.is_none() {
            return false;
        }
        self.error = Some(self.machine_text("sessions.error.remote_manage", cx));
        cx.notify();
        true
    }

    /// What the tabs of the window use.
    fn in_use(&self) -> Vec<InUse> {
        self.open_tabs.iter().map(|tab| tab.uses.clone()).collect()
    }

    /// The name field of `row`, when its name is being edited.
    pub(super) fn renaming_input(&self, row: Row) -> Option<Entity<InputState>> {
        let renaming = self.renaming.as_ref()?;
        let same = match (row, &renaming.target) {
            (Row::File(session), Target::File(target)) => session.path == target.path,
            (Row::Shell(entry), Target::Shell(target)) => entry.id == target.id,
            _ => false,
        };
        same.then(|| renaming.input.clone())
    }

    /// Edit `target`'s name in its row, starting from the name it has.
    pub(super) fn start_rename(
        &mut self,
        target: &Target,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_rename(false, window, cx);
        if self.refuse_remote_manage(cx) {
            return;
        }
        let name = match target {
            Target::File(session) => session.name.clone(),
            Target::Shell(entry) => entry.name.clone(),
            Target::Claude(_) => return,
        }
        .unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(name)
                .placeholder(title)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                // Enter saves, and so does clicking away, as in the Files tree.
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_rename(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.error = None;
        self.renaming = Some(Renaming {
            target: target.clone(),
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// End the rename in progress, saving the typed name when `commit` (a
    /// blank one saves nothing, as in Pi).
    pub(super) fn finish_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        if renaming.input.focus_handle(cx).is_focused(window) {
            self.filter.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
        let typed = renaming.input.read(cx).value().to_string();
        let Some(name) = commit.then(|| manage::clean_name(&typed)).flatten() else {
            return;
        };
        let unchanged = match &renaming.target {
            Target::File(session) => session.name.as_deref() == Some(name.as_str()),
            Target::Shell(entry) => entry.name.as_deref() == Some(name.as_str()),
            Target::Claude(_) => true,
        };
        if !unchanged {
            self.rename(renaming.target, name, cx);
        }
    }

    /// Name `target`: through the tab whose backend runs it (it keeps the
    /// session in memory and its title follows), else in the file.
    fn rename(&mut self, target: Target, name: String, cx: &mut Context<Self>) {
        let key = target.key();
        let agent = pi_rpc::resolve_homes().agent;
        let open = self.in_use();
        self._manage = cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let session = locate(target, &agent)?;
                    let shown: Vec<PathBuf> = open
                        .into_iter()
                        .filter_map(|used| match used {
                            InUse::File(file) => Some(file),
                            InUse::Claude { .. } => None,
                        })
                        .filter(|file| same_file(file, &session.path))
                        .collect();
                    Some((session.path, shown))
                })
                .await;
            let Some((path, shown)) = found else {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(language::text(cx, "sessions.error.missing"));
                    cx.notify();
                });
                return;
            };
            let in_tab = this
                .update(cx, |this, cx| this.rename_in_tab(&shown, &name, cx))
                .unwrap_or(true);
            let written = if in_tab {
                Ok(())
            } else {
                let name = name.clone();
                cx.background_executor()
                    .spawn(async move { append_name(&path, &name) })
                    .await
            };
            let _ = this.update(cx, |this, cx| {
                match written {
                    Ok(()) => {
                        this.renamed(&key, &name);
                        if !in_tab && !shown.is_empty() {
                            cx.emit(SessionsEvent::Renamed { files: shown, name });
                        }
                    }
                    Err(error) => this.error = Some(rename_error(&error, cx)),
                }
                cx.notify();
            });
        });
    }

    /// Rename through the tab whose running backend has one of `shown` open;
    /// whether one did.
    fn rename_in_tab(&self, shown: &[PathBuf], name: &str, cx: &mut Context<Self>) -> bool {
        let live = self.open_tabs.iter().find_map(|tab| {
            let session = tab.session.as_ref()?;
            let file = session.read(cx).live_session_file()?;
            shown.contains(file).then(|| session.clone())
        });
        match live {
            Some(session) => {
                session.update(cx, |session, cx| session.rename(name.to_string(), cx));
                true
            }
            None => false,
        }
    }

    /// Show the new name in the row, without reading the list again.
    fn renamed(&mut self, key: &RowKey, name: &str) {
        match key {
            RowKey::File(path) => {
                for session in self.sessions.iter_mut().filter(|s| &s.path == path) {
                    session.name = Some(name.to_string());
                }
            }
            RowKey::Shell(id) => {
                for entry in self.entries.iter_mut().filter(|e| &e.id == id) {
                    entry.name = Some(name.to_string());
                }
            }
        }
    }

    /// Ask before deleting `target` (titled `title`), once nothing stops it;
    /// otherwise say what does.
    pub(super) fn ask_delete(
        &mut self,
        target: &Target,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refuse_remote_manage(cx) {
            return;
        }
        self.error = None;
        let target = target.clone();
        let agent = pi_rpc::resolve_homes().agent;
        let profile = self.claude.profile.clone();
        let open = self.in_use();
        self._manage = cx.spawn_in(window, async move |this, cx| {
            let checked = cx
                .background_executor()
                .spawn(async move {
                    let saved = saved(target, &agent, profile)?;
                    let blocker = saved.blocker(&open);
                    Some((saved, blocker))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match checked {
                    None => this.error = Some(language::text(cx, "sessions.error.missing")),
                    Some((saved, Some(blocker))) => {
                        let error = DeleteError::Blocked(blocker);
                        this.error = Some(saved.failure(&error, &title, cx))
                    }
                    Some((saved, None)) => this.confirm_delete(saved, title, window, cx),
                }
                cx.notify();
            });
        });
    }

    fn confirm_delete(
        &mut self,
        saved: Saved,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let (asked, name) = (saved.clone(), title.clone());
        asked.confirm(&name, false, window, cx, move |_, cx| {
            let (saved, title) = (saved.clone(), title.clone());
            let _ = this.update(cx, |this, cx| this.delete(saved, title, cx));
        });
    }

    fn delete(&mut self, saved: Saved, title: String, cx: &mut Context<Self>) {
        let open = self.in_use();
        let trash = delete::trash(cx);
        self._manage = cx.spawn(async move |this, cx| {
            let (saved, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = saved.delete(&open, &trash);
                    (saved, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(left) => {
                        this.deleted(&saved, cx);
                        if let Some(left) = left {
                            this.error = Some(delete::left_text(&left, &title, cx));
                        }
                    }
                    Err(error) => this.error = Some(saved.failure(&error, &title, cx)),
                }
                cx.notify();
            });
        });
    }

    /// Drop the deleted conversation's row, from whichever source listed it.
    fn deleted(&mut self, saved: &Saved, cx: &mut Context<Self>) {
        match saved {
            Saved::Gentle(_) => {
                self.entries.retain(|entry| entry.id != saved.id());
                self.sessions.retain(|session| session.path != saved.path());
            }
            Saved::Claude { path, .. } => {
                self.claude.conversations.retain(|c| &c.path != path);
                // What an import would bring may have counted it.
                if self.listing == Listing::Claude {
                    self.reload_claude(cx);
                }
            }
        }
    }
}

fn rename_error(error: &RenameError, cx: &App) -> String {
    let why = match error {
        RenameError::NotASession => language::text(cx, "sessions.rename.not_a_session"),
        RenameError::Busy => language::text(cx, "sessions.rename.busy"),
        RenameError::Io(error) => error.to_string(),
    };
    format!("{}: {why}", language::text(cx, "sessions.rename.failed"))
}
