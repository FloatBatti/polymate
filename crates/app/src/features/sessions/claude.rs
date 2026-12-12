//! Claude Code's conversations in the Sessions screen: the ones the
//! browsed folder's Claude profile keeps (`<profile>/claude/projects`),
//! opened in a Claude Code tab that resumes them, and the import that brings
//! the user's own (`~/.claude`, the `claude` command's and Claude Desktop's
//! Code tab's) into that profile (`claude_profile::import`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use gentle_core::claude_code::conversations::{self, Conversation};
use gpui_kit::*;

use super::view::same_file;
use super::{Listing, Scope, SessionsEvent, SessionsView};
use crate::features::claude_profile::import::{self, Outcome};
use crate::features::claude_profile::{self, Profile};

/// Where the import of the user's conversations stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum ImportState {
    /// Not looked at yet, or the user has no Claude Code conversations.
    #[default]
    Hidden,
    Checking,
    /// `copy` would be copied (new, or grown there); `keep` were continued
    /// here and stay as they are.
    Ready {
        copy: usize,
        keep: usize,
    },
    Running {
        done: usize,
        total: usize,
    },
    Done(Outcome),
    /// Nothing would be copied and some can't be: what an import would say.
    Stuck(Outcome),
}

/// The Claude Code half of the screen.
#[derive(Default)]
pub(super) struct ClaudeList {
    /// The browsed folder's profile: where conversations are listed from
    /// and imported into.
    pub(super) profile: Option<Profile>,
    /// The user's own Claude Code folder, imported from
    /// (`import::source_config`).
    pub(super) source: Option<PathBuf>,
    pub(super) conversations: Vec<Conversation>,
    /// The listed transcripts that are the tab's, resolved when the list
    /// loads.
    pub(super) current_rows: Vec<PathBuf>,
    pub(super) loading: bool,
    pub(super) import: ImportState,
    pub(super) _load: Option<Task<()>>,
    pub(super) _import: Option<Task<()>>,
}

/// Whether `conversation` ran in `cwd`. Blocking (it may resolve both):
/// call off the UI thread.
fn ran_in(conversation: &Conversation, cwd: &Path) -> bool {
    !conversation.cwd.as_os_str().is_empty() && same_file(&conversation.cwd, cwd)
}

/// The profile's conversations in `scope`, and those that are `current`.
fn load(
    profile: Option<&Profile>,
    cwd: &Path,
    scope: Scope,
    current: Option<&Path>,
) -> (Vec<Conversation>, Vec<PathBuf>) {
    let Some(profile) = profile else {
        return (Vec::new(), Vec::new());
    };
    let list: Vec<Conversation> = conversations::list(&profile.claude_dir())
        .into_iter()
        .filter(|conversation| scope == Scope::All || ran_in(conversation, cwd))
        .collect();
    let current_rows = current
        .map(|current| {
            list.iter()
                .filter(|conversation| same_file(current, &conversation.path))
                .map(|conversation| conversation.path.clone())
                .collect()
        })
        .unwrap_or_default();
    (list, current_rows)
}

impl SessionsView {
    /// Show Gentle Shell's sessions or Claude Code's conversations.
    pub(super) fn set_listing(&mut self, listing: Listing, cx: &mut Context<Self>) {
        // Another machine's tab never lists this computer's Claude Code.
        let listing = if self.machine.is_some() {
            Listing::Gentle
        } else {
            listing
        };
        if self.listing != listing {
            self.listing = listing;
            self.error = None;
            self.reload(cx);
        }
    }

    /// List the profile's conversations again, and see what an import would
    /// bring (unless one is running, or one just finished and says so).
    pub(super) fn reload_claude(&mut self, cx: &mut Context<Self>) {
        let claude = &mut self.claude;
        claude.loading = true;
        let (profile, source) = (claude.profile.clone(), claude.source.clone());
        let (cwd, scope, current) = (self.cwd.clone(), self.scope, self.current.clone());
        let check = !matches!(
            claude.import,
            ImportState::Running { .. } | ImportState::Done(_)
        );
        if check {
            claude.import = ImportState::Checking;
        }
        claude._load = Some(cx.spawn(async move |this, cx| {
            let (list, current_rows, plan) = cx
                .background_executor()
                .spawn(async move {
                    let (list, current_rows) =
                        load(profile.as_ref(), &cwd, scope, current.as_deref());
                    let plan = match (check, profile, source) {
                        (true, Some(profile), Some(from)) => {
                            let items = import::plan(&from, &profile);
                            let stuck = import::unsure(&profile, &items);
                            Some((items, stuck))
                        }
                        _ => None,
                    };
                    (list, current_rows, plan)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let claude = &mut this.claude;
                claude.conversations = list;
                claude.current_rows = current_rows;
                claude.loading = false;
                if check {
                    claude.import = match plan {
                        Some((items, stuck)) if !items.is_empty() => {
                            match (import::pending(&items), stuck) {
                                ((0, _), Some(outcome)) => ImportState::Stuck(outcome),
                                ((copy, keep), _) => ImportState::Ready { copy, keep },
                            }
                        }
                        _ => ImportState::Hidden,
                    };
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Bring the user's Claude Code conversations into the profile, showing
    /// how far it got, then list them.
    pub(super) fn start_import(&mut self, cx: &mut Context<Self>) {
        let (Some(profile), Some(from)) = (self.claude.profile.clone(), self.claude.source.clone())
        else {
            return;
        };
        if matches!(self.claude.import, ImportState::Running { .. }) {
            return;
        }
        let total = match self.claude.import {
            ImportState::Ready { copy, .. } => copy,
            _ => 0,
        };
        self.claude.import = ImportState::Running { done: 0, total };
        let done = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicBool::new(false));
        let (progress, over) = (done.clone(), finished.clone());
        self.claude._import = Some(cx.spawn(async move |this, cx| {
            let work = cx.background_executor().spawn(async move {
                let items = import::plan(&from, &profile);
                let outcome = import::run(&profile, &items, |done, _| {
                    progress.store(done, Ordering::Relaxed);
                });
                over.store(true, Ordering::Relaxed);
                outcome
            });
            // How far it got, a few times a second, until it ends.
            while !finished.load(Ordering::Relaxed) {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let done = done.load(Ordering::Relaxed);
                let _ = this.update(cx, |this, cx| {
                    if let ImportState::Running { done: shown, .. } = &mut this.claude.import {
                        *shown = done;
                        cx.notify();
                    }
                });
            }
            let outcome = work.await;
            let _ = this.update(cx, |this, cx| {
                this.claude.import = ImportState::Done(outcome);
                this.reload_claude(cx);
            });
        }));
        cx.notify();
    }

    /// Open a Claude Code conversation: the tab already showing it closes the
    /// screen; otherwise a Claude Code tab in its folder resumes it.
    pub(super) fn open_claude(&mut self, conversation: &Conversation, cx: &mut Context<Self>) {
        if self.claude.current_rows.contains(&conversation.path) {
            cx.emit(SessionsEvent::Close);
            return;
        }
        let cwd = if conversation.cwd.is_dir() {
            conversation.cwd.clone()
        } else {
            self.cwd.clone()
        };
        cx.emit(SessionsEvent::OpenClaude {
            path: conversation.path.clone(),
            cwd,
        });
    }
}

/// The profile a list of `cwd`'s conversations reads.
pub(super) fn profile_for(cwd: &Path) -> Option<Profile> {
    claude_profile::for_folder(cwd)
}
