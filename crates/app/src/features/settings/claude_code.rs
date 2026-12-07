//! General's Claude Code card, shown in place of Gentle Shell's homes and
//! launcher while Claude Code is the engine: the `claude` program the app
//! runs, its version and the folder that holds the Claude profiles.

use std::path::PathBuf;

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{actions, pending_row, row, section};
use crate::shared::language;

/// Where the `claude` program was looked for, off the UI thread.
#[derive(Default)]
pub(super) struct ClaudeCode {
    /// `None` until the look answers; then the program, if any.
    program: Option<Option<PathBuf>>,
    task: Option<Task<()>>,
}

impl SettingsView {
    /// Look for the `claude` the tabs run (it reads the disk and the PATH).
    pub(super) fn refresh_claude_code(&mut self, cx: &mut Context<Self>) {
        self.claude_code.task = Some(cx.spawn(async move |this, cx| {
            let program = cx
                .background_executor()
                .spawn(async { pi_rpc::claude::program() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.claude_code.program = Some(program);
                cx.notify();
            });
        }));
    }

    /// The program, its version (the setup checklist's own look) and the
    /// profiles folder, with a button that opens it.
    pub(super) fn claude_code_section(&self, cx: &mut Context<Self>) -> Div {
        let checking = || language::text(cx, "settings.general.shell.checking");
        let not_found = || language::text(cx, "settings.general.shell.not_found");
        let program_label = language::text(cx, "settings.general.claude.program");
        let version_label = language::text(cx, "settings.general.claude.version");
        let program = match &self.claude_code.program {
            None => pending_row(program_label, checking()).into_any_element(),
            Some(found) => row(
                program_label,
                found
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(not_found),
            )
            .into_any_element(),
        };
        let version = match self.setup.read(cx).claude_version() {
            None => pending_row(version_label, checking()).into_any_element(),
            Some(found) => row(version_label, found.unwrap_or_else(not_found)).into_any_element(),
        };
        let dir = crate::features::claude_profile::profiles_dir();
        section(
            IconName::SquareTerminal,
            language::text(cx, "settings.nav.general.claude_code"),
        )
        .child(program)
        .child(version)
        .child(row(
            language::text(cx, "settings.general.claude.profiles_dir"),
            dir.as_ref()
                .map(|dir| dir.display().to_string())
                .unwrap_or_else(|| "—".into()),
        ))
        .child(
            actions().mt_2().child(
                ActionButton::new("open-profiles-dir")
                    .secondary()
                    .small()
                    .icon(Icon::new(IconName::FolderOpen))
                    .label(language::text(
                        cx,
                        "settings.general.claude.open_profiles_dir",
                    ))
                    .disabled(dir.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(dir) = &dir {
                            cx.open_url(&format!("file://{}", dir.display()))
                        }
                    }),
            ),
        )
    }
}
