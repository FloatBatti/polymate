//! A Claude Code tab's MCP servers and claude.ai connectors, as Claude Code
//! has them now: their status, connecting one again and signing in to one,
//! without restarting the tab. Configuration's MCP page shows them.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::*;
use serde_json::{Value, json};

use super::SessionView;

/// Claude Code's word for a server waiting for its sign-in.
pub(crate) const NEEDS_AUTH: &str = "needs-auth";
/// Claude Code's word for a server it is connecting to.
const PENDING: &str = "pending";

/// How often they are read again while one connects or is signed in to, and
/// how many times: Claude Code says nothing when that ends.
const WATCH_EVERY: Duration = Duration::from_secs(2);
const WATCHES: usize = 150;

/// An MCP server of the tab's session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct McpServer {
    pub name: String,
    /// Claude Code's word for it (`connected`, `failed`, [`NEEDS_AUTH`]…).
    pub status: String,
    /// Why it isn't connected, when Claude Code said.
    pub error: Option<String>,
}

/// What the tab knows of them.
#[derive(Default)]
pub(super) struct McpServers {
    list: Vec<McpServer>,
    /// The ones being connected again.
    connecting: HashSet<String>,
    /// Why the last try at each failed.
    failed: HashMap<String, String>,
    /// The one whose sign-in page was opened.
    signing_in: Option<String>,
    /// Reads them again while [`McpServers::waits`].
    watch: Option<Task<()>>,
}

impl McpServers {
    /// The list a `get_state` or `get_mcp_servers` answer carries.
    pub(super) fn read(&mut self, data: &Value) {
        self.list = servers_of(data);
        let list = &self.list;
        self.failed.retain(|name, _| {
            list.iter()
                .any(|server| server.name == *name && server.status != "connected")
        });
    }

    /// Each server as the page shows it.
    fn shown(&self) -> Vec<McpServer> {
        let shown = self.list.iter().map(|server| {
            let mut server = server.clone();
            if self.connecting.contains(&server.name) {
                server.status = PENDING.into();
                server.error = None;
            } else if server.error.is_none() {
                server.error = self.failed.get(&server.name).cloned();
            }
            server
        });
        shown.collect()
    }

    /// Whether one is connecting, or waits for the sign-in under way.
    fn waits(&self) -> bool {
        self.list.iter().any(|server| {
            server.status == PENDING
                || server.status == NEEDS_AUTH && self.signing_in.as_ref() == Some(&server.name)
        })
    }
}

/// The servers an answer names: a missing status reads as unknown, and a
/// nameless entry is left out.
pub(super) fn servers_of(data: &Value) -> Vec<McpServer> {
    let servers = data["mcpServers"].as_array().into_iter().flatten();
    servers
        .filter_map(|server| {
            Some(McpServer {
                name: server["name"].as_str()?.to_string(),
                status: server["status"].as_str().unwrap_or("unknown").to_string(),
                error: server["error"].as_str().map(str::to_string),
            })
        })
        .collect()
}

/// The sign-in page an answer carries, when it is a web page.
fn sign_in_page(data: &Value) -> Option<&str> {
    let url = data["authUrl"].as_str()?;
    let web = url.starts_with("https://") || url.starts_with("http://");
    web.then_some(url)
}

impl SessionView {
    /// The MCP servers and claude.ai connectors of a Claude Code tab's
    /// session; none on a Gentle Shell tab.
    pub(crate) fn mcp_servers(&self) -> Vec<McpServer> {
        self.mcp.shown()
    }

    /// Ask a Claude Code tab for its MCP servers as they are now. A server
    /// from before `get_mcp_servers` (another machine's) still has the list
    /// its session started with. A failure changes nothing and says nothing
    /// in the conversation.
    pub(crate) fn refresh_mcp_servers(&mut self, cx: &mut Context<Self>) {
        self.mcp.watch = None;
        self.read_mcp_servers(cx);
    }

    fn read_mcp_servers(&mut self, cx: &mut Context<Self>) {
        if !self.claude() || !self.backend.is_ready() {
            return;
        }
        self.request(
            json!({"type": "get_mcp_servers"}),
            cx,
            |this, result, cx| {
                if let Ok(data) = result {
                    this.mcp.read(&data);
                    if this.mcp.watch.is_none() && this.mcp.waits() {
                        this.watch_mcp_servers(cx);
                    }
                    return;
                }
                this.request(json!({"type": "get_state"}), cx, |this, result, _| {
                    if let Ok(state) = result {
                        this.mcp.read(&state);
                    }
                });
            },
        );
    }

    /// Connect MCP server `name` again.
    pub(crate) fn reconnect_mcp_server(&mut self, name: &str, cx: &mut Context<Self>) {
        self.ask_mcp_server("reconnect_mcp_server", name, cx, |_, _, _, _| {});
    }

    /// Open the sign-in page of MCP server `name`: Claude Code connects it
    /// once the person signed in there.
    pub(crate) fn sign_in_mcp_server(&mut self, name: &str, cx: &mut Context<Self>) {
        self.ask_mcp_server("sign_in_mcp_server", name, cx, |this, name, data, cx| {
            if let Some(page) = sign_in_page(data) {
                cx.open_url(page);
                this.mcp.signing_in = Some(name.to_string());
            }
        });
    }

    /// Whether the person can sign in to MCP servers from here: their pages
    /// come back to the machine the agent runs on.
    pub(crate) fn signs_in_to_mcp(&self) -> bool {
        self.remote_machine().is_none()
    }

    /// Send `command` about server `name`, showing it as connecting until it
    /// answers, then read them all again.
    fn ask_mcp_server(
        &mut self,
        command: &str,
        name: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &str, &Value, &mut Context<Self>) + 'static,
    ) {
        if !self.claude() || !self.backend.is_ready() {
            return;
        }
        if !self.mcp.connecting.insert(name.to_string()) {
            return;
        }
        self.mcp.failed.remove(name);
        let name = name.to_string();
        let command = json!({"type": command, "name": name});
        self.request(command, cx, move |this, result, cx| {
            this.mcp.connecting.remove(&name);
            match result {
                Ok(data) => then(this, &name, &data, cx),
                Err(error) => {
                    let error = format!("{error:#}");
                    // Claude Code's way to say what the status says better.
                    if !error.contains("Server status: ") {
                        this.mcp.failed.insert(name, error);
                    }
                }
            }
            this.refresh_mcp_servers(cx);
        });
        cx.notify();
    }

    fn watch_mcp_servers(&mut self, cx: &mut Context<Self>) {
        self.mcp.watch = Some(cx.spawn(async move |this, cx| {
            for _ in 0..WATCHES {
                cx.background_executor().timer(WATCH_EVERY).await;
                let waits = this.update(cx, |this, cx| {
                    let waits = this.mcp.waits();
                    if waits {
                        this.read_mcp_servers(cx);
                    }
                    waits
                });
                if !matches!(waits, Ok(true)) {
                    return;
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{McpServer, McpServers, PENDING, servers_of, sign_in_page};

    #[test]
    fn servers_are_read_from_an_answer() {
        let data = json!({"mcpServers": [
            {"name": "Unity", "status": "failed", "error": "Connection closed"},
            {"name": "claude.ai Gmail"},
            {"status": "connected"},
        ]});
        let server = |name: &str, status: &str, error: Option<&str>| McpServer {
            name: name.into(),
            status: status.into(),
            error: error.map(str::to_string),
        };
        assert_eq!(
            servers_of(&data),
            [
                server("Unity", "failed", Some("Connection closed")),
                server("claude.ai Gmail", "unknown", None),
            ]
        );
        assert!(servers_of(&json!({})).is_empty());
    }

    /// A server being connected again says so, and one that couldn't says
    /// why until it connects.
    #[test]
    fn a_server_shows_how_its_last_try_went() {
        let mut mcp = McpServers::default();
        let says = |status: &str| json!({"mcpServers": [{"name": "Unity", "status": status}]});
        mcp.read(&says("failed"));
        mcp.connecting.insert("Unity".into());
        assert_eq!(mcp.shown()[0].status, PENDING);
        mcp.connecting.clear();
        mcp.failed.insert("Unity".into(), "no such program".into());
        mcp.read(&says("failed"));
        assert_eq!(mcp.shown()[0].error.as_deref(), Some("no such program"));
        mcp.read(&says("connected"));
        assert_eq!(mcp.shown()[0].error, None);
        mcp.read(&says("failed"));
        assert_eq!(mcp.shown()[0].error, None, "that was another time");
    }

    /// They are read again only while one connects, or waits for a sign-in
    /// that was started here.
    #[test]
    fn they_are_watched_while_one_connects() {
        let mut mcp = McpServers::default();
        let mut waits = |status: &str, signing_in: Option<&str>| {
            mcp.read(&json!({"mcpServers": [{"name": "Jira", "status": status}]}));
            mcp.signing_in = signing_in.map(str::to_string);
            mcp.waits()
        };
        assert!(waits("pending", None));
        assert!(!waits("needs-auth", None));
        assert!(!waits("needs-auth", Some("Other")));
        assert!(waits("needs-auth", Some("Jira")));
        assert!(!waits("connected", Some("Jira")));
        assert!(!waits("failed", None));
    }

    #[test]
    fn only_a_web_page_opens_to_sign_in() {
        let page = |url: &str| sign_in_page(&json!({"authUrl": url})).is_some();
        assert!(page("https://example.com/authorize?x=1"));
        assert!(page("http://127.0.0.1:9/authorize"));
        assert!(!page("file:///c:/windows/system32/calc.exe"));
        assert!(!page("ms-settings:taskbar"));
        assert!(sign_in_page(&json!({})).is_none());
    }
}
