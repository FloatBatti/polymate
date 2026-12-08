//! The offer, made once, to bring the user's own Claude Code conversations
//! (`~/.claude`: the `claude` command's and Claude Desktop's Code tab's) into
//! the Claude profile of the workspace, so moving to the app does not start
//! from an empty list. Dismissed is an answer: Sessions and Configuration ›
//! Agents › Claude profiles keep the same import at hand.

use std::path::Path;
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use serde_json::Value;

use super::Workspace;
use crate::features::claude_profile::{self, Profile, import};
use crate::shared::{language, themes};

/// The settings key that records the offer was made.
const OFFERED: &str = "claudeImportOffered";

/// How long after the window opens the offer waits, so it does not land
/// among the first screen's own notices.
const AFTER: Duration = Duration::from_secs(4);

/// How many conversations an import from `from` into `profile` would copy,
/// unless the offer was already made (`settings` records it). Blocking:
/// call off the UI thread.
pub(super) fn offer_count(settings: &Path, from: &Path, profile: &Profile) -> Option<usize> {
    if themes::read_key(settings, OFFERED).is_some() {
        return None;
    }
    let (copy, _) = import::pending(&import::plan(from, profile));
    (copy > 0).then_some(copy)
}

impl Workspace {
    /// Make the offer once, when there is something to bring.
    pub(super) fn offer_claude_import(
        root: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        // Tests never look at the machine's own Claude Code folder.
        if cfg!(test) {
            return Task::ready(());
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(AFTER).await;
            let found = cx
                .background_executor()
                .spawn(async move {
                    let settings = themes::store_path()?;
                    let from = import::source_config()?;
                    let profile = claude_profile::for_folder(&root)
                        .or_else(claude_profile::default_profile)?;
                    let count = offer_count(&settings, &from, &profile)?;
                    Some((settings, profile, count))
                })
                .await;
            let Some((settings, profile, count)) = found else {
                return;
            };
            let _ = this.update_in(cx, |_, window, cx| {
                let _ = themes::write_key(&settings, OFFERED, Value::Bool(true));
                let message = language::text(cx, "workspace.claude_import.offer")
                    .replace("{}", &count.to_string());
                let label = language::text(cx, "sessions.claude.import.button");
                window.push_notification(
                    Notification::info(message)
                        .title(language::text(cx, "workspace.claude_import.title"))
                        .action(move |_, _, cx| {
                            let profile = profile.clone();
                            Button::new("claude-import-offer")
                                .primary()
                                .label(label.clone())
                                .on_click(cx.listener(move |note, _, window, cx| {
                                    bring(profile.clone(), window, cx);
                                    note.dismiss(window, cx);
                                }))
                        }),
                    cx,
                );
            });
        })
    }
}

/// Run the import into `profile` and say what it did.
fn bring(profile: Profile, window: &mut Window, cx: &mut App) {
    let Some(from) = import::source_config() else {
        return;
    };
    window
        .spawn(cx, async move |cx| {
            let outcome = cx
                .background_executor()
                .spawn(
                    async move { import::run(&profile, &import::plan(&from, &profile), |_, _| {}) },
                )
                .await;
            let _ = cx.update(|window, cx| {
                let count = |key: &'static str, n: usize| {
                    language::text(cx, key).replace("{}", &n.to_string())
                };
                let mut text = count("sessions.claude.import.done", outcome.copied);
                if outcome.failed > 0 {
                    text = format!(
                        "{text} {}",
                        count("sessions.claude.import.failed", outcome.failed)
                    );
                }
                text = format!(
                    "{text} {}",
                    language::text(cx, "workspace.claude_import.where")
                );
                let note = if outcome.failed > 0 || outcome.error.is_some() {
                    Notification::warning(text)
                } else {
                    Notification::success(text)
                };
                window.push_notification(note, cx);
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::offer_count;
    use crate::features::claude_profile::Profile;

    #[test]
    fn the_offer_counts_what_an_import_would_bring_and_is_made_once() {
        let root = std::env::temp_dir().join(format!("poly-claude-offer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let settings = root.join("settings.json");
        let from = root.join("home/.claude");
        let profile = Profile::at(&root.join("profiles"), "default").unwrap();
        // Nothing to bring: no offer.
        assert_eq!(offer_count(&settings, &from, &profile), None);

        let source = from
            .join("projects/C--work")
            .join("4101518f-899d-4c0a-a6f8-ebf23c162a12.jsonl");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(
            &source,
            "{\"type\":\"user\",\"message\":{\"content\":\"Hello\"}}\n",
        )
        .unwrap();
        assert_eq!(offer_count(&settings, &from, &profile), Some(1));

        crate::shared::themes::write_key(&settings, super::OFFERED, true.into()).unwrap();
        assert_eq!(offer_count(&settings, &from, &profile), None);
        let _ = fs::remove_dir_all(&root);
    }
}
