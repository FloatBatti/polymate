//! Moving a saved conversation to the system's trash, Gentle Shell's or
//! Claude Code's, once nothing shows or runs it: what the Sessions screen
//! (`manage`) and a tab's menu (`workspace::delete_conversation`) share.
//!
//! A Claude Code conversation is its transcript in the folder's Claude
//! profile and, when there is one, the folder beside it (its subagents'
//! transcripts, its tools' results). Only what
//! [`conversations::stored`] finds in that profile is ever taken, never
//! anything of the user's own `~/.claude`, and it is noted for the import
//! (`claude_profile::import::delete_copy`), which doesn't bring it back.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gentle_core::claude_code::conversations;
use gentle_core::sessions::SessionSummary;
use gentle_core::sessions::manage::{self as rules, DeleteBlocker};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::*;

use super::manage::{delete_blocker, local_pids, process_exists, publishers, shown, trash_session};
use super::summary::cached_summary;
use crate::features::claude_profile::{self, Profile, import};
use crate::features::session::InUse;
use crate::shared::language;

/// What moves a path to the system's trash. Blocking.
pub(crate) type Trash = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// The trash a test gives the app: one that never reaches the system's.
#[cfg(test)]
pub(crate) struct TestTrash(pub Trash);

#[cfg(test)]
impl Global for TestTrash {}

/// The system's trash; in tests, the one given ([`TestTrash`]), else none.
pub(crate) fn trash(_cx: &App) -> Trash {
    #[cfg(test)]
    return _cx.try_global::<TestTrash>().map_or_else(
        || Arc::new(|_: &Path| Err("this test gave no trash".to_string())) as Trash,
        |trash| trash.0.clone(),
    );
    #[cfg(not(test))]
    Arc::new(crate::platform::trash::move_to_trash)
}

/// Why a conversation was not deleted.
#[derive(Debug)]
pub(crate) enum DeleteError {
    Blocked(DeleteBlocker),
    /// Its file is gone, or is not where its conversations are kept.
    Missing,
    /// It could not be noted for the import, which would bring it back.
    Note(String),
    Trash(String),
}

/// What stayed of a conversation whose transcript went to the trash: the
/// folder beside it, and why.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Left {
    pub folder: PathBuf,
    pub why: String,
}

/// A saved conversation to delete.
#[derive(Clone)]
pub(crate) enum Saved {
    /// A Gentle Shell session file.
    Gentle(Box<SessionSummary>),
    /// The Claude Code conversation `id`, whose transcript is `path`, in
    /// `profile`.
    Claude {
        profile: Profile,
        path: PathBuf,
        id: String,
    },
}

/// The Claude profile under `profiles` that keeps the transcript `path`, by
/// its spelling alone (no disk): none for one kept anywhere else, as the
/// user's own `~/.claude`.
fn profile_in(profiles: &Path, path: &Path) -> Option<Profile> {
    // <profiles>/<id>/claude/projects/<folder>/<conversation>.jsonl
    let id = path.ancestors().nth(4)?.file_name()?.to_str()?;
    let profile = Profile::at(profiles, id)?;
    let project = path.parent()?.parent()?;
    (project == profile.claude_dir().join("projects")).then_some(profile)
}

/// The conversation `path` is in `profile`, and nowhere of the user's own
/// Claude Code. Blocking: call off the UI thread.
fn stored(profile: &Profile, path: &Path) -> Option<conversations::Stored> {
    let own = import::own_configs(profile);
    conversations::stored(&profile.claude_dir(), &own, path)
}

impl Saved {
    /// The Gentle Shell session saved in `path`. Blocking: call off the UI
    /// thread.
    pub(crate) fn gentle(path: &Path) -> Option<Self> {
        cached_summary(path).map(|session| Self::Gentle(Box::new(session)))
    }

    /// The Claude Code conversation whose transcript is `path`, in
    /// `profile`; `None` for a file that names none.
    pub(super) fn claude_in(profile: Profile, path: &Path) -> Option<Self> {
        Some(Self::Claude {
            id: conversations::conversation_id(path)?,
            path: path.to_path_buf(),
            profile,
        })
    }

    /// The Claude Code conversation whose transcript is `path`, in whichever
    /// of the app's Claude profiles keeps it; `None` for one kept anywhere
    /// else. No disk.
    pub(crate) fn claude(path: &Path) -> Option<Self> {
        Self::claude_in(profile_in(&claude_profile::profiles_dir()?, path)?, path)
    }

    pub(super) fn path(&self) -> &Path {
        match self {
            Self::Gentle(session) => &session.path,
            Self::Claude { path, .. } => path,
        }
    }

    pub(super) fn id(&self) -> &str {
        match self {
            Self::Gentle(session) => &session.id,
            Self::Claude { id, .. } => id,
        }
    }

    /// Whether there is something to delete. Blocking: call off the UI
    /// thread.
    pub(crate) fn exists(&self) -> bool {
        match self {
            Self::Gentle(session) => session.path.is_file(),
            Self::Claude { profile, path, .. } => stored(profile, path).is_some(),
        }
    }

    /// What stops it from being deleted now: a tab of this window that shows
    /// it or goes on from it (`open`, what the tabs use), or a process that
    /// runs it. A Claude Code tab always runs on this computer, so a Claude Code
    /// process that is gone is known to be. Blocking: call off the UI thread.
    pub(crate) fn blocker(&self, open: &[InUse]) -> Option<DeleteBlocker> {
        match self {
            Self::Gentle(session) => {
                delete_blocker(session, open, &pi_rpc::resolve_homes().agent, local_pids())
            }
            Self::Claude { profile, path, id } => {
                let resumed = |forked: bool| {
                    open.iter().any(|used| {
                        matches!(used, InUse::Claude { id: used, fork }
                            if used == id && *fork == forked)
                    })
                };
                let in_tab = shown(open, path) || resumed(false);
                if !in_tab && resumed(true) {
                    return Some(DeleteBlocker::Forked);
                }
                let running = publishers(&profile.claude_dir().join("sessions"), |text| {
                    rules::claude_publisher(text, id)
                });
                rules::delete_blocker(in_tab, &running, |pid| !process_exists(pid))
            }
        }
    }

    /// Move it to `trash`, checking what stops it again right before; what
    /// stayed of it, if anything. Blocking: call off the UI thread.
    pub(crate) fn delete(
        &self,
        open: &[InUse],
        trash: &Trash,
    ) -> Result<Option<Left>, DeleteError> {
        let (profile, path) = match self {
            Self::Gentle(session) => {
                let agent = pi_rpc::resolve_homes().agent;
                return trash_session(session, open, &agent, local_pids(), trash).map(|()| None);
            }
            Self::Claude { profile, path, .. } => (profile, path),
        };
        let stored = || stored(profile, path).ok_or(DeleteError::Missing);
        let key = stored()?.key;
        import::delete_copy(profile, &key, || {
            // Looked at again here: a running import may have held this up.
            let stored = stored()?;
            if let Some(blocker) = self.blocker(open) {
                return Err(DeleteError::Blocked(blocker));
            }
            trash(&stored.transcript).map_err(DeleteError::Trash)?;
            Ok(stored.folder.and_then(|folder| {
                let why = trash(&folder).err()?;
                Some(Left { folder, why })
            }))
        })
        .map_err(|error| DeleteError::Note(error.to_string()))?
    }

    /// Why the conversation titled `title` was not deleted.
    pub(crate) fn failure(&self, error: &DeleteError, title: &str, cx: &App) -> String {
        let quoted = format!("\u{201c}{title}\u{201d}");
        match error {
            DeleteError::Blocked(blocker) => {
                let why = match (blocker, self) {
                    (DeleteBlocker::OpenInTab, _) => "sessions.delete.open_in_tab",
                    (DeleteBlocker::Forked, _) => "sessions.delete.forked",
                    (DeleteBlocker::Running, Self::Gentle(_)) => "sessions.delete.running",
                    (DeleteBlocker::Running, Self::Claude { .. }) => {
                        "sessions.delete.running_claude"
                    }
                };
                format!("{quoted} {}", language::text(cx, why))
            }
            DeleteError::Missing => language::text(cx, "sessions.error.missing"),
            DeleteError::Note(error) => format!(
                "{quoted} {} ({error})",
                language::text(cx, "sessions.delete.not_noted")
            ),
            DeleteError::Trash(error) => format!(
                "{} {quoted} {}: {error}",
                language::text(cx, "sessions.delete.failed_prefix"),
                language::text(cx, "sessions.delete.failed_suffix")
            ),
        }
    }

    /// What is asked before deleting it, as `title`: the question, naming it,
    /// and what becomes of it. `closes_tab`: it is asked from the tab that
    /// shows it, which closes.
    pub(crate) fn question(&self, title: &str, closes_tab: bool, cx: &App) -> (String, String) {
        let (heading, why) = match self {
            Self::Gentle(_) => ("sessions.delete.title_prefix", "sessions.delete.why"),
            Self::Claude { .. } => (
                "sessions.delete.claude.title_prefix",
                "sessions.delete.claude.why",
            ),
        };
        let heading = format!("{} \u{201c}{title}\u{201d}?", language::text(cx, heading));
        let mut description = language::text(cx, why);
        if closes_tab {
            description = format!(
                "{} {description}",
                language::text(cx, "sessions.delete.closes_tab")
            );
        }
        (heading, description)
    }

    /// Ask before deleting it ([`Self::question`]); `delete` runs on "Move to
    /// Trash", once the question has closed: it may ask something else
    /// (closing a workspace's last tab does), and the kit closes the newest
    /// dialog after a button's handler.
    pub(crate) fn confirm(
        &self,
        title: &str,
        closes_tab: bool,
        window: &mut Window,
        cx: &mut App,
        delete: impl Fn(&mut Window, &mut App) + 'static,
    ) {
        let (heading, description) = self.question(title, closes_tab, cx);
        let ok = language::text(cx, "sessions.delete.ok");
        let cancel = language::text(cx, "sessions.delete.cancel");
        let delete = std::rc::Rc::new(delete);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let delete = delete.clone();
            alert
                .title(heading.clone())
                .description(description.clone())
                .ok_text(ok.clone())
                .cancel_text(cancel.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let delete = delete.clone();
                    window.defer(cx, move |window, cx| delete(window, cx));
                    true
                })
        });
    }
}

/// What stayed of the conversation titled `title`, whose transcript went.
pub(crate) fn left_text(left: &Left, title: &str, cx: &App) -> String {
    format!(
        "\u{201c}{title}\u{201d} {} {}: {}",
        language::text(cx, "sessions.delete.left"),
        left.folder.display(),
        left.why
    )
}
