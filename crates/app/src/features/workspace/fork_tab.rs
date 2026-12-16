//! Fork, in a tab's right-click menu: a new tab on a copy of the tab's
//! whole conversation (`session::tab_fork`), drawn right under it as its
//! child. The original tab, and the backend it runs, stay as they are: the
//! copy is made from what its agent saved, even while it works.

use gpui_kit::component::notification::Notification;

use super::*;
use crate::features::session::tab_fork;

/// What a fork of a tab copies: its focused agent's saved conversation.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ForkSource {
    pub engine: pi_rpc::Engine,
    pub cwd: PathBuf,
    /// A Gentle Shell session file, or a Claude Code transcript.
    pub file: PathBuf,
    pub title: Option<String>,
    /// A hand-off opened the tab: its fork is a hand-off's tab too, and
    /// never gets the agent's hand-off.
    pub child: bool,
}

/// The copy made for a fork.
pub(super) enum Forked {
    /// A new Gentle Shell session file.
    Gentle(PathBuf),
    /// A Claude Code conversation and the entry the copy goes on from.
    Claude { session: String, at: String },
}

/// A saved agent pane's engine, as restoring it decides: its own, else
/// Gentle Shell for one that followed a server session, else the engine new
/// tabs get.
fn saved_engine(saved: &SavedPane) -> pi_rpc::Engine {
    match (saved.engine, &saved.served) {
        (Some(engine), _) => engine,
        (None, Some(_)) => pi_rpc::Engine::Gentle,
        (None, None) => pi_rpc::Engine::for_new_tabs(),
    }
}

/// Whether `file` is a conversation `engine` can fork, without looking at
/// the disk: a Claude Code transcript must name its conversation (the app
/// found it on this computer, whatever runs the tab); a Gentle Shell
/// session file must be written (`answered`: Gentle Shell writes it with
/// the first answer) and within this computer's reach on `runs_on`, the
/// backend that keeps it (here or in WSL, not through a command).
fn forkable(
    engine: pi_rpc::Engine,
    file: &std::path::Path,
    answered: bool,
    runs_on: &gentle_core::backend::Backend,
) -> bool {
    match engine {
        pi_rpc::Engine::Claude => pi_rpc::claude::conversation_id(file).is_some(),
        pi_rpc::Engine::Gentle => {
            !file.as_os_str().is_empty() && answered && tab_fork::gentle_reachable(runs_on)
        }
    }
}

/// What forking a tab whose focused pane was saved as `saved` copies: an
/// agent's conversation, once it has one.
pub(super) fn saved_fork_source(saved: &SavedPane) -> Option<ForkSource> {
    if saved.kind != PaneKind::Agent {
        return None;
    }
    let engine = saved_engine(saved);
    let file = match engine {
        pi_rpc::Engine::Claude => saved.claude_transcript.clone(),
        pi_rpc::Engine::Gentle => saved.session.clone(),
    }?;
    // A saved conversation was written once: a file gone since says so
    // when the copy is made.
    let runs_on = crate::features::backend::for_tab(&saved.cwd);
    forkable(engine, &file, true, &runs_on).then(|| ForkSource {
        engine,
        cwd: saved.cwd.clone(),
        file,
        title: saved.title.clone(),
        child: saved.hand_off_child,
    })
}

/// What a failed fork says: why, in the app's language for the reasons a
/// user may meet, else in the failure's own words.
fn fork_failure(why: &tab_fork::ForkError, cx: &App) -> String {
    let reason = match why.key() {
        Some(key) => language::text(cx, key),
        None => why.detail().to_string(),
    };
    format!(
        "{} {reason}",
        language::text(cx, "workspace.tabs.fork_failed")
    )
}

impl Workspace {
    /// What forking `tab` copies: its focused pane's agent conversation,
    /// once one is saved. None for terminals, files and other panes, for an
    /// agent that has saved nothing yet, for another machine's session and
    /// for a Gentle Shell tab whose backend keeps its files out of reach.
    /// Cheap, from what the tab knows (no disk): the menu asks it for every
    /// row.
    pub(super) fn fork_source(&self, tab: &Tab, cx: &App) -> Option<ForkSource> {
        let TabState::Built { focused, .. } = &tab.state else {
            return tab.state.saved_focused().and_then(saved_fork_source);
        };
        let pane = self.panes.get(focused)?;
        if pane.item.kind != PaneKind::Agent {
            return None;
        }
        let session = pane.session.as_ref()?.read(cx);
        if session.is_remote() {
            return None;
        }
        let (engine, file) = (session.engine(), session.session_file()?);
        let runs_on = session.credential_backend();
        forkable(engine, &file, session.has_saved_answer(), &runs_on).then(|| ForkSource {
            engine,
            cwd: session.cwd().clone(),
            file,
            title: session.named_title(),
            child: session.is_hand_off_child(),
        })
    }

    /// Fork tab `id`: copy its conversation off the UI thread, then open
    /// the copy in a new tab under it. A copy that fails says why.
    pub(super) fn fork_tab(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter())
            .find(|tab| tab.id == id)
        else {
            return;
        };
        let Some(source) = self.fork_source(tab, cx) else {
            return;
        };
        // The copy runs where the original does.
        let backend = tab
            .focused()
            .and_then(|pane| self.panes.get(&pane)?.session.clone())
            .map(|session| session.read(cx).credential_backend());
        let keeps = backend
            .clone()
            .unwrap_or_else(|| crate::features::backend::for_tab(&source.cwd));
        let (engine, file) = (source.engine, source.file.clone());
        cx.spawn_in(window, async move |this, cx| {
            let made = cx
                .background_executor()
                .spawn(async move {
                    match engine {
                        pi_rpc::Engine::Gentle => {
                            tab_fork::fork_session_file(&file, &keeps).map(Forked::Gentle)
                        }
                        pi_rpc::Engine::Claude => tab_fork::claude_fork(&file)
                            .map(|(session, at)| Forked::Claude { session, at }),
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match made {
                Ok(forked) => this.open_tab_fork(id, source, backend, forked, window, cx),
                Err(why) => {
                    window.push_notification(Notification::warning(fork_failure(&why, cx)), cx)
                }
            });
        })
        .detach();
    }

    /// The fork's own tab, under tab `parent`, titled as the original was
    /// until its agent names it.
    pub(super) fn open_tab_fork(
        &mut self,
        parent: usize,
        source: ForkSource,
        backend: Option<gentle_core::backend::Backend>,
        forked: Forked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resume = match &forked {
            Forked::Gentle(file) => Some(file.clone()),
            Forked::Claude { .. } => None,
        };
        let pane = self.new_agent_pane(source.cwd, None, resume, source.engine, false, window, cx);
        if let Some(session) = self.panes.get(&pane).and_then(|p| p.session.clone()) {
            session.update(cx, |session, _| {
                session.set_restored_title(source.title);
                if let Some(backend) = backend {
                    session.set_fork_backend(backend);
                }
                if let Forked::Claude { session: id, at } = forked {
                    session.fork_claude_on_start(id, at);
                }
                if source.child {
                    session.mark_hand_off_child();
                }
            });
        }
        if let Some(pane) = self.panes.get_mut(&pane) {
            pane.sync_chrome(cx);
        }
        self.push_child_tab(pane, Some(parent), window, cx);
        self.schedule_save(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::TestAppContext;

    use super::super::Space;
    use super::super::tab_panel::tests::with_workspace;
    use super::{ForkSource, Forked, forkable, saved_fork_source};
    use crate::features::workspaces::{ClaudeFork, SavedPane};
    use crate::shared::pane::PaneKind;

    fn agent(engine: Option<pi_rpc::Engine>) -> SavedPane {
        SavedPane {
            kind: PaneKind::Agent,
            cwd: PathBuf::from("/work"),
            path: None,
            session: None,
            title: Some("Plan".into()),
            engine,
            claude_transcript: None,
            served: None,
            hand_off_child: false,
            hand_off_tool: false,
            claude_fork: None,
        }
    }

    /// Fork shows where the copy can be made: a Claude Code transcript
    /// (read on this computer) on any backend; a Gentle Shell session once
    /// its first answer wrote the file, here or in WSL, never through a
    /// command (OrbStack, Lima, docker), whose files are out of reach.
    #[test]
    fn fork_shows_only_where_the_copy_can_be_made() {
        use gentle_core::backend::Backend;
        use pi_rpc::Engine::{Claude, Gentle};
        let wsl = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        let command = Backend::Command {
            prefix: vec!["orb".into(), "-m".into(), "dev".into()],
        };
        let session = std::path::Path::new("/s/2026_a.jsonl");
        assert!(forkable(Gentle, session, true, &Backend::Local));
        assert!(forkable(Gentle, session, true, &wsl));
        assert!(!forkable(Gentle, session, true, &command));
        assert!(
            !forkable(Gentle, session, false, &Backend::Local),
            "no answer written yet"
        );
        assert!(!forkable(
            Gentle,
            std::path::Path::new(""),
            true,
            &Backend::Local
        ));
        let transcript = PathBuf::from("/p/5c0f5b1e-1111-4c0a-a6f8-ebf23c162a12.jsonl");
        for backend in [Backend::Local, wsl, command] {
            assert!(
                forkable(Claude, &transcript, false, &backend),
                "{backend:?}"
            );
        }
    }

    /// Only an agent with a saved conversation can be forked: a Gentle
    /// Shell session file, or a Claude Code transcript that names its
    /// conversation.
    #[test]
    fn only_a_saved_agent_conversation_forks() {
        let gentle = SavedPane {
            session: Some(PathBuf::from("/sessions/a.jsonl")),
            ..agent(Some(pi_rpc::Engine::Gentle))
        };
        assert_eq!(
            saved_fork_source(&gentle),
            Some(ForkSource {
                engine: pi_rpc::Engine::Gentle,
                cwd: PathBuf::from("/work"),
                file: PathBuf::from("/sessions/a.jsonl"),
                title: Some("Plan".into()),
                child: false,
            })
        );
        assert_eq!(
            saved_fork_source(&agent(Some(pi_rpc::Engine::Gentle))),
            None
        );
        let id = "5c0f5b1e-1111-4c0a-a6f8-ebf23c162a12";
        let claude = SavedPane {
            claude_transcript: Some(PathBuf::from(format!("/p/{id}.jsonl"))),
            ..agent(Some(pi_rpc::Engine::Claude))
        };
        assert_eq!(
            saved_fork_source(&claude).map(|source| source.engine),
            Some(pi_rpc::Engine::Claude)
        );
        // A Claude Code tab never forks a Gentle Shell file, nor a
        // transcript that names no conversation.
        let wrong = SavedPane {
            session: Some(PathBuf::from("/sessions/a.jsonl")),
            ..agent(Some(pi_rpc::Engine::Claude))
        };
        assert_eq!(saved_fork_source(&wrong), None);
        let unnamed = SavedPane {
            claude_transcript: Some(PathBuf::from("/p/notes.txt")),
            ..agent(Some(pi_rpc::Engine::Claude))
        };
        assert_eq!(saved_fork_source(&unnamed), None);
        // A server session saved without an engine was Gentle Shell.
        let served = SavedPane {
            served: Some("s1".into()),
            session: Some(PathBuf::from("/sessions/a.jsonl")),
            ..agent(None)
        };
        assert_eq!(
            saved_fork_source(&served).map(|source| source.engine),
            Some(pi_rpc::Engine::Gentle)
        );
    }

    /// Fork opens the copy in a new tab under the original, which keeps its
    /// pane and conversation; an agent with nothing saved has no Fork.
    #[gpui::test]
    fn a_menu_fork_opens_the_copy_under_its_tab(cx: &mut TestAppContext) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Gentle, window, cx);
            let parent = ws.space().unwrap().tabs[0].id;
            let live = ws.focused_pane().unwrap();
            assert_eq!(
                ws.fork_source(&ws.space().unwrap().tabs[0], cx),
                None,
                "nothing saved yet"
            );
            let dir = std::env::temp_dir();
            let copy = dir.join("copy.jsonl");
            let source = ForkSource {
                engine: pi_rpc::Engine::Gentle,
                cwd: dir.clone(),
                file: dir.join("original.jsonl"),
                title: Some("Plan".into()),
                child: false,
            };
            ws.open_tab_fork(
                parent,
                source,
                None,
                Forked::Gentle(copy.clone()),
                window,
                cx,
            );
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 2);
            assert_eq!(tabs[0].focused(), Some(live), "the original keeps its pane");
            assert_eq!(ws.panes[&live].session_file, None);
            assert_eq!(tabs[1].parent, Some(parent));
            let fork = tabs[1].focused().unwrap();
            let fork_pane = fork;
            assert_eq!(ws.panes[&fork].session_file.as_ref(), Some(&copy));
            assert_eq!(ws.space().unwrap().active, 1, "the fork is shown");
            let forked = ws.fork_source(&ws.space().unwrap().tabs[1], cx).unwrap();
            assert_eq!(forked.file, copy, "a fork forks too");

            let id = "5c0f5b1e-1111-4c0a-a6f8-ebf23c162a12";
            let claude = ForkSource {
                engine: pi_rpc::Engine::Claude,
                cwd: dir.clone(),
                file: dir.join(format!("{id}.jsonl")),
                title: None,
                child: false,
            };
            let at = Forked::Claude {
                session: id.into(),
                at: "a1".into(),
            };
            let child = ws.space().unwrap().tabs[1].id;
            ws.open_tab_fork(child, claude, None, at, window, cx);
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs[2].parent, Some(child));
            let pane = tabs[2].focused().unwrap();
            let session = ws.panes[&pane].session.clone().unwrap();
            assert_eq!(session.read(cx).engine(), pi_rpc::Engine::Claude);

            // Until Claude Code saves the fork, the window saves where it
            // goes on from, and a restore starts the same fork again.
            let saved = ws.saved_pane(pane, cx).unwrap();
            let fork = Some(ClaudeFork {
                session: id.into(),
                at: "a1".into(),
            });
            assert_eq!(saved.claude_fork, fork);
            assert_eq!(saved.claude_transcript, None);
            let json = serde_json::to_value(&saved).unwrap();
            assert_eq!(json["claude_fork"]["session"], id);
            assert_eq!(serde_json::from_value::<SavedPane>(json).unwrap(), saved);
            let back = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
            assert_eq!(ws.saved_pane(back, cx).unwrap().claude_fork, fork);
            // A Gentle Shell tab, and an older file, save none.
            assert_eq!(ws.saved_pane(fork_pane, cx).unwrap().claude_fork, None);
            let older = serde_json::json!({"kind": "agent", "cwd": "/w"});
            assert_eq!(
                serde_json::from_value::<SavedPane>(older)
                    .unwrap()
                    .claude_fork,
                None
            );
        });
    }

    #[test]
    fn terminals_and_files_do_not_fork() {
        for kind in [
            PaneKind::Terminal,
            PaneKind::File,
            PaneKind::Canvas,
            PaneKind::Artifacts,
        ] {
            let pane = SavedPane {
                kind,
                session: Some(PathBuf::from("/sessions/a.jsonl")),
                ..agent(Some(pi_rpc::Engine::Gentle))
            };
            assert_eq!(saved_fork_source(&pane), None, "{kind:?}");
        }
    }
}
