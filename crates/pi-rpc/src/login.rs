//! Provider sign-in without a terminal. Pi has no RPC login command, so this
//! drives Pi's own `ModelRuntime.login` through a small Node helper
//! (`login-helper.mjs`) that speaks JSONL, and which writes `auth.json` itself.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, anyhow};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::home::{Homes, gentle_pi_root, pi_package};
use crate::launch::{LaunchSpec, child_path, resolve_node};

const SCRIPT: &str = include_str!("login-helper.mjs");

/// Providers whose account (subscription) sign-in this app does not offer.
/// Anthropic allows Claude Pro/Max sign-in only in Claude Code and Claude.ai;
/// other apps use an API key (code.claude.com/docs/en/legal-and-compliance).
const SIGN_IN_WITHHELD: &[&str] = &["anthropic"];

/// This app withholds `provider`'s account sign-in; its API key still works.
pub fn sign_in_withheld(provider: &str) -> bool {
    SIGN_IN_WITHHELD.contains(&provider)
}

/// Drop the account sign-in of the providers in [`SIGN_IN_WITHHELD`], and
/// the providers then left with no way to sign in, unless signed in already
/// (so they can still be signed out).
fn withhold_sign_ins(mut list: Vec<ProviderInfo>) -> Vec<ProviderInfo> {
    for provider in &mut list {
        if sign_in_withheld(&provider.id) {
            provider.oauth = None;
        }
    }
    list.retain(|p| p.configured || p.oauth.is_some() || p.api_key.is_some());
    list
}

/// The helper's `login` request, refused for a withheld account sign-in.
fn login_request(provider: &str, oauth: bool) -> Result<Value> {
    if oauth && sign_in_withheld(provider) {
        return Err(anyhow!(
            "{provider} allows its subscription sign-in only in its own apps: sign in with an API key"
        ));
    }
    Ok(json!({
        "type": "login",
        "provider": provider,
        "authType": if oauth { "oauth" } else { "api_key" },
    }))
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub configured: bool,
    pub source: Option<String>,
    pub oauth: Option<OAuthInfo>,
    #[serde(rename = "apiKey")]
    pub api_key: Option<ApiKeyInfo>,
    /// Signed in with an account (OAuth), not a key; false from a helper
    /// that does not say.
    #[serde(default, rename = "usingOAuth")]
    pub using_oauth: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct OAuthInfo {
    pub label: String,
    pub subscription: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ApiKeyInfo {
    pub interactive: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct PromptOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthPrompt {
    Text {
        message: String,
        placeholder: Option<String>,
    },
    Secret {
        message: String,
        placeholder: Option<String>,
    },
    Select {
        message: String,
        options: Vec<PromptOption>,
    },
    ManualCode {
        message: String,
        placeholder: Option<String>,
    },
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthEvent {
    Info {
        message: String,
    },
    AuthUrl {
        url: String,
        instructions: Option<String>,
    },
    DeviceCode {
        #[serde(rename = "userCode")]
        user_code: String,
        #[serde(rename = "verificationUri")]
        verification_uri: String,
    },
    Progress {
        message: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoginMessage {
    Ready,
    Providers(Vec<ProviderInfo>),
    Prompt { id: u64, prompt: AuthPrompt },
    PromptDismissed(u64),
    Event(AuthEvent),
    Done,
    Error(String),
    Exited,
}

fn parse(line: &str) -> Option<LoginMessage> {
    let value: Value = serde_json::from_str(line).ok()?;
    Some(match value["type"].as_str()? {
        "ready" => LoginMessage::Ready,
        "providers" => LoginMessage::Providers(withhold_sign_ins(
            serde_json::from_value(value["providers"].clone()).ok()?,
        )),
        "prompt" => LoginMessage::Prompt {
            id: value["id"].as_u64()?,
            prompt: serde_json::from_value(value["prompt"].clone()).ok()?,
        },
        "prompt_dismissed" => LoginMessage::PromptDismissed(value["id"].as_u64()?),
        "event" => LoginMessage::Event(serde_json::from_value(value["event"].clone()).ok()?),
        "done" => LoginMessage::Done,
        "error" => LoginMessage::Error(
            value["message"]
                .as_str()
                .unwrap_or("Sign-in failed")
                .to_string(),
        ),
        _ => return None,
    })
}

/// The helper's arguments: the script, the Pi package, and — when the launch
/// knows it — the gentle-pi package, which publishes the providers the helper
/// registers ([`gentle_pi_root`], `runtime/provider-configs.mjs`). Without it
/// the helper signs in exactly as it did before.
fn helper_args(script: &Path, package: &Path, gentle_pi: Option<&Path>) -> Vec<OsString> {
    let mut args = vec![
        script.as_os_str().to_owned(),
        package.as_os_str().to_owned(),
    ];
    args.extend(gentle_pi.map(|root| root.as_os_str().to_owned()));
    args
}

pub struct LoginHelper {
    stdin: Mutex<Option<ChildStdin>>,
    child: Arc<Mutex<Child>>,
}

impl LoginHelper {
    pub fn spawn(
        spec: &LaunchSpec,
        homes: &Homes,
    ) -> Result<(Self, async_channel::Receiver<LoginMessage>)> {
        let package = pi_package(spec)?;
        // A Shell without a locatable gentle-pi package keeps the providers it
        // already had: the helper treats the argument as optional.
        let gentle_pi = gentle_pi_root(spec);
        // A self-contained or managed install runs its own Node; the PATH may have none.
        let node = match &spec.bundled {
            Some(bundled) => bundled.node.clone(),
            None => resolve_node(&spec.cwd)?,
        };
        let script =
            std::env::temp_dir().join(format!("batrix-ai-login-{}.mjs", env!("CARGO_PKG_VERSION")));
        if std::fs::read_to_string(&script).ok().as_deref() != Some(SCRIPT) {
            std::fs::write(&script, SCRIPT)?;
        }
        let mut command = crate::command(node);
        command
            .args(helper_args(&script, &package, gentle_pi.as_deref()))
            .current_dir(&spec.cwd)
            .env("PI_CODING_AGENT_DIR", &homes.agent)
            .env("PATH", child_path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command
            .spawn()
            .context("failed to start the sign-in helper")?;
        crate::job::contain(&child);
        let stdin = child.stdin.take().context("helper stdin")?;
        let stdout = child.stdout.take().context("helper stdout")?;
        let (tx, rx) = async_channel::unbounded();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(message) = parse(&line)
                    && tx.send_blocking(message).is_err()
                {
                    return;
                }
            }
            let _ = tx.send_blocking(LoginMessage::Exited);
        });
        Ok((
            Self {
                stdin: Mutex::new(Some(stdin)),
                child: Arc::new(Mutex::new(child)),
            },
            rx,
        ))
    }

    fn send(&self, value: Value) -> Result<()> {
        let mut guard = self.stdin.lock().unwrap();
        let stdin = guard
            .as_mut()
            .ok_or_else(|| anyhow!("sign-in helper closed"))?;
        let mut line = serde_json::to_vec(&value)?;
        line.push(b'\n');
        stdin.write_all(&line)?;
        stdin.flush()?;
        Ok(())
    }

    pub fn list(&self) -> Result<()> {
        self.send(json!({"type": "list"}))
    }
    pub fn login(&self, provider: &str, oauth: bool) -> Result<()> {
        self.send(login_request(provider, oauth)?)
    }
    pub fn logout(&self, provider: &str) -> Result<()> {
        self.send(json!({"type": "logout", "provider": provider}))
    }
    pub fn answer(&self, id: u64, value: &str) -> Result<()> {
        self.send(json!({"type": "response", "id": id, "value": value}))
    }
    pub fn cancel_prompt(&self, id: u64) -> Result<()> {
        self.send(json!({"type": "cancel_prompt", "id": id}))
    }
    pub fn cancel(&self) -> Result<()> {
        self.send(json!({"type": "cancel"}))
    }
}

impl Drop for LoginHelper {
    fn drop(&mut self) {
        self.stdin.lock().unwrap().take();
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        // Reaped, or it stays a zombie until the app exits.
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The helper's arguments as the app builds them: the script and the Pi
    /// package as before, and the gentle-pi package only when one is known.
    #[test]
    fn helper_args_carry_the_gentle_pi_root_only_when_known() {
        let args = |gentle_pi: Option<&Path>| {
            helper_args(
                Path::new("helper.mjs"),
                Path::new("pi-coding-agent"),
                gentle_pi,
            )
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
        };
        assert_eq!(args(None), ["helper.mjs", "pi-coding-agent"]);
        assert_eq!(
            args(Some(Path::new("gentle-pi"))),
            ["helper.mjs", "pi-coding-agent", "gentle-pi"]
        );
    }

    /// Anthropic allows Claude Pro/Max sign-in only in Claude Code and
    /// Claude.ai: the list keeps Anthropic's API key and drops its account
    /// sign-in, and a provider left with no way to sign in is not listed.
    #[test]
    fn the_anthropic_subscription_sign_in_is_withheld() {
        let providers = r#"{"type":"providers","providers":[
            {"id":"anthropic","name":"Anthropic","configured":false,"source":null,"oauth":{"label":"Anthropic (Claude Pro/Max)","subscription":true},"apiKey":{"interactive":true}},
            {"id":"github-copilot","name":"GitHub Copilot","configured":false,"source":null,"oauth":{"label":"GitHub Copilot","subscription":true},"apiKey":null}
        ]}"#;
        let LoginMessage::Providers(list) = parse(providers).unwrap() else {
            panic!()
        };
        let anthropic = list.iter().find(|p| p.id == "anthropic").unwrap();
        assert_eq!(anthropic.oauth, None);
        assert_eq!(anthropic.api_key, Some(ApiKeyInfo { interactive: true }));
        let copilot = list.iter().find(|p| p.id == "github-copilot").unwrap();
        assert_eq!(
            copilot.oauth.as_ref().map(|o| o.label.as_str()),
            Some("GitHub Copilot"),
            "other providers keep their account sign-in"
        );

        let oauth_only = r#"{"type":"providers","providers":[
            {"id":"anthropic","name":"Anthropic","configured":false,"source":null,"oauth":{"label":"Anthropic (Claude Pro/Max)","subscription":true},"apiKey":null},
            {"id":"anthropic","name":"Anthropic","configured":true,"source":"stored","oauth":{"label":"Anthropic (Claude Pro/Max)","subscription":true},"apiKey":null}
        ]}"#;
        let LoginMessage::Providers(list) = parse(oauth_only).unwrap() else {
            panic!()
        };
        assert_eq!(
            list.len(),
            1,
            "a signed-in provider stays listed, so it can be signed out"
        );
        assert!(list[0].configured);
    }

    /// `usingOAuth` says a stored sign-in is an account one; a helper from
    /// before it (no field) reads as not.
    #[test]
    fn a_stored_account_sign_in_is_read() {
        let providers = r#"{"type":"providers","providers":[
            {"id":"anthropic","name":"Anthropic","configured":true,"source":"stored","usingOAuth":true,"oauth":{"label":"Anthropic (Claude Pro/Max)","subscription":true},"apiKey":{"interactive":true}},
            {"id":"groq","name":"Groq","configured":true,"source":"stored","oauth":null,"apiKey":{"interactive":true}}
        ]}"#;
        let LoginMessage::Providers(list) = parse(providers).unwrap() else {
            panic!()
        };
        assert!(list[0].using_oauth, "withholding keeps the stored kind");
        assert_eq!(list[0].oauth, None);
        assert!(!list[1].using_oauth);
    }

    #[test]
    fn a_login_request_refuses_the_anthropic_subscription_sign_in() {
        assert!(login_request("anthropic", true).is_err());
        assert_eq!(
            login_request("anthropic", false).unwrap(),
            json!({"type": "login", "provider": "anthropic", "authType": "api_key"})
        );
        assert_eq!(
            login_request("github-copilot", true).unwrap(),
            json!({"type": "login", "provider": "github-copilot", "authType": "oauth"})
        );
        assert!(sign_in_withheld("anthropic"));
        assert!(!sign_in_withheld("github-copilot"));
    }

    #[test]
    fn helper_records_parse() {
        let providers = r#"{"type":"providers","providers":[{"id":"openai-codex","name":"OpenAI","configured":false,"source":null,"oauth":{"label":"ChatGPT Plus/Pro (Codex)","subscription":true},"apiKey":{"interactive":true}}]}"#;
        let LoginMessage::Providers(list) = parse(providers).unwrap() else {
            panic!()
        };
        assert_eq!(
            list[0].oauth.as_ref().unwrap().label,
            "ChatGPT Plus/Pro (Codex)"
        );
        assert!(list[0].api_key.as_ref().unwrap().interactive);

        let prompt = r#"{"type":"prompt","id":3,"prompt":{"type":"select","message":"How?","options":[{"id":"browser","label":"Browser"}]}}"#;
        assert!(matches!(
            parse(prompt),
            Some(LoginMessage::Prompt {
                id: 3,
                prompt: AuthPrompt::Select { .. }
            })
        ));

        let device = r#"{"type":"event","event":{"type":"device_code","userCode":"AB-12","verificationUri":"https://github.com/login/device","intervalSeconds":5}}"#;
        assert_eq!(
            parse(device),
            Some(LoginMessage::Event(AuthEvent::DeviceCode {
                user_code: "AB-12".into(),
                verification_uri: "https://github.com/login/device".into()
            }))
        );
        assert_eq!(
            parse(r#"{"type":"event","event":{"type":"new_kind"}}"#),
            Some(LoginMessage::Event(AuthEvent::Other))
        );
    }
}
