//! The Pi extension behind generative UI: the `gentle_ui` tool the agent
//! shows diagrams with and the `gentle-ui:event` command the app sends the
//! user's edits through. Shipped inside the app and written to its data
//! folder, where every Pi agent tab loads it with `--extension`. Claude Code
//! tabs run the same file through `gentle-ui-mcp.mjs`, an MCP server under
//! Node written next to it (`pi_rpc::genui`), which also serves Gentle
//! Shell's design tools from its installed package when there is one.

use std::path::{Path, PathBuf};

const SOURCE: &str = include_str!("gentle-ui.ts");
const MCP_SOURCE: &str = include_str!("gentle-ui-mcp.mjs");

/// Write the extension to the app's data folder; its path, or `None` when it
/// can't be written.
pub fn install() -> Option<PathBuf> {
    let path = crate::shared::data_dir::app()?
        .join("extensions")
        .join("gentle-ui.ts");
    write_if_changed(&path, SOURCE)?;
    // Claude Code tabs: the MCP server that runs it, next to it.
    let server = path.with_file_name("gentle-ui-mcp.mjs");
    if write_if_changed(&server, MCP_SOURCE).is_some() {
        pi_rpc::genui::set_scripts(server, path.clone());
    }
    Some(path)
}

/// Write `text` to `path` unless it already holds it, so an unchanged file
/// isn't rewritten on every start.
pub(crate) fn write_if_changed(path: &Path, text: &str) -> Option<()> {
    if std::fs::read_to_string(path).ok().as_deref() != Some(text) {
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::write(path, text).ok()?;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::SOURCE;

    /// The Handoff button's prompt reaches Pi through the extension's
    /// command, kept in the conversation unseen.
    #[test]
    fn the_extension_keeps_hidden_prompts_out_of_the_chat() {
        let command = format!(
            "const PROMPT_COMMAND = \"{}\";",
            gentle_core::hidden_prompt::COMMAND
        );
        let message = format!(
            "const PROMPT_MESSAGE = \"{}\";",
            gentle_core::hidden_prompt::MESSAGE
        );
        assert!(SOURCE.contains(&command), "{command}");
        assert!(SOURCE.contains(&message), "{message}");
        assert!(SOURCE.contains("pi.registerCommand(PROMPT_COMMAND, {"));
        assert!(
            SOURCE.contains("{ customType: PROMPT_MESSAGE, display: false, content: text.trim() }")
        );
    }
}
