//! The tailnet listener's trust: the machine's own Tailscale (`tailscaled`)
//! says who each caller is, through its CLI (`tailscale status --json`,
//! `tailscale whois --json`), which knows how to reach `tailscaled` on each
//! system. As Rex's tailnet listener, the server lets in by default only
//! the Tailscale user who owns this machine, from an untagged device; with
//! `--tailnet-allow-identified`, anyone Tailscale identifies (the tailnet's
//! access rules then decide who can reach the port). A tagged machine has
//! no owner, so it lets in nobody without that option.
//!
//! Besides `--tailnet`, this machine's own programs switch the listener on
//! and off while the server runs (Configuration → Remote access, "Reachable
//! from the tailnet"); the switch is kept in `<server state>/tailnet.json`
//! ([`Switch`]), so the server listens again when it starts.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use pi_rpc::remote::relay::{PhoneRun, PhoneSetup, TailscaleState};
use serde_json::Value;

/// How long a `tailscale` command may take.
const CLI_DEADLINE: Duration = Duration::from_secs(10);

/// Whether the server listens on the tailnet, and on which port, as this
/// machine's programs last switched it: `{"enabled":bool,"port":n}`. Phone
/// access is switched the same way, in its own file (`web.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switch {
    pub enabled: bool,
    pub port: u16,
}

impl Switch {
    fn file(state: &Path) -> PathBuf {
        state.join("tailnet.json")
    }

    /// The switch saved in `state`; off on the default port when there is
    /// none or it can't be read.
    pub fn load(state: &Path) -> Self {
        Self::read(&Self::file(state), pi_rpc::remote::tailnet::DEFAULT_PORT)
    }

    pub fn save(&self, state: &Path) -> Result<()> {
        self.write(&Self::file(state))
    }

    /// The switch saved in `file`; off on `port` when there is none or it
    /// can't be read.
    pub fn read(file: &Path, port: u16) -> Self {
        let saved = std::fs::read_to_string(file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let saved = saved.as_ref();
        Self {
            enabled: saved.is_some_and(|saved| saved["enabled"] == true),
            port: saved
                .and_then(|saved| saved["port"].as_u64())
                .and_then(|port| u16::try_from(port).ok())
                .filter(|port| *port > 0)
                .unwrap_or(port),
        }
    }

    /// Save it in `file`, owner only.
    pub fn write(&self, file: &Path) -> Result<()> {
        let text = serde_json::json!({"enabled": self.enabled, "port": self.port});
        crate::saved::write_private(file, &text.to_string())
    }
}

/// The Tailscale CLI of this machine.
pub struct Tailscale {
    program: PathBuf,
}

/// What `tailscale status` says about this machine.
#[derive(Debug, PartialEq)]
pub struct Status {
    pub addresses: Vec<IpAddr>,
    /// The user who owns this machine; `None` for a tagged one.
    pub owner: Option<i64>,
    pub owner_login: String,
    /// Its MagicDNS name, without the trailing dot; `None` without MagicDNS.
    pub name: Option<String>,
}

/// Who a caller is, as `tailscale whois` says.
#[derive(Debug, PartialEq)]
pub struct Caller {
    pub user: i64,
    pub login: String,
    /// Its machine's name.
    pub node: String,
    /// Its machine is tagged (a server, CI), owned by no person.
    pub tagged: bool,
}

/// Who the tailnet listener lets in.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    owner: Option<i64>,
    allow_identified: bool,
}

impl Status {
    /// Its Tailscale machine name: its MagicDNS name's first label (not
    /// `Self.HostName`, the OS's hostname); `None` without MagicDNS.
    pub fn machine(&self) -> Option<&str> {
        let name = self.name.as_deref()?.split('.').next()?;
        (!name.is_empty()).then_some(name)
    }
}

impl Tailscale {
    /// `$GENTLE_SHELL_TAILSCALE`, else `tailscale` on the PATH, else where
    /// Tailscale's own installer puts it (the macOS app's CLI, or
    /// `Program Files\Tailscale` on Windows, found even when installed
    /// after this server started).
    pub fn find() -> Result<Self> {
        let program = std::env::var_os("GENTLE_SHELL_TAILSCALE")
            .filter(|program| !program.is_empty())
            .map(PathBuf::from)
            .or_else(|| pi_rpc::find_program("tailscale"))
            .or_else(|| installed_cli().filter(|cli| cli.is_file()))
            .ok_or_else(|| {
                // The PATH is the one the server started with: Tailscale
                // installed since is found only once it starts again.
                anyhow!(
                    "--tailnet needs Tailscale on this machine, and its tailscale CLI was not \
                     found. Installed since this server started? Restart the server \
                     (`polymate-server stop`, then start it or reopen Polymate), or set \
                     GENTLE_SHELL_TAILSCALE to the CLI's path"
                )
            })?;
        Ok(Self { program })
    }

    pub fn status(&self) -> Result<Status> {
        parse_status(&self.json(&["status", "--json", "--peers=false"])?)
    }

    pub fn whois(&self, caller: SocketAddr) -> Result<Caller> {
        parse_whois(&self.json(&["whois", "--json", &caller.to_string()])?)
    }

    /// Run `tailscale args`, keeping what it prints. One still running at
    /// the deadline (`tailscale serve` waits while Serve isn't enabled on
    /// the tailnet, `tailscale up` while its sign-in isn't done, each after
    /// naming the page) is stopped, and what it printed by then is its
    /// output. Built with `pi_rpc::command`, so on Windows the detached
    /// server's `tailscale.exe` opens no console window of its own.
    fn run(&self, args: &[&str]) -> Ran {
        use std::io::Read as _;
        use std::sync::mpsc;

        let spawned = pi_rpc::command(&self.program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                return Ran {
                    ok: false,
                    output: format!("could not run {}: {error}", self.program.display()),
                };
            }
        };
        // What a run killed at its deadline leaves running ends with the
        // server at the latest (Windows; elsewhere a no-op).
        pi_rpc::contain(&child);
        let (sender, printed) = mpsc::channel::<Vec<u8>>();
        let readers: Vec<Box<dyn std::io::Read + Send>> = [
            child
                .stdout
                .take()
                .map(|out| Box::new(out) as Box<dyn std::io::Read + Send>),
            child
                .stderr
                .take()
                .map(|err| Box::new(err) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        .collect();
        for mut reader in readers {
            let sender = sender.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 || sender.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let deadline = std::time::Instant::now() + CLI_DEADLINE;
        let mut output = Vec::new();
        let mut closed = false;
        let ok = loop {
            if closed {
                std::thread::sleep(Duration::from_millis(50));
            } else {
                match printed.recv_timeout(Duration::from_millis(100)) {
                    Ok(chunk) => output.extend(chunk),
                    Err(mpsc::RecvTimeoutError::Disconnected) => closed = true,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            // Its pipes closed, it may still run: waited for only until
            // the deadline too.
            if closed && let Ok(Some(status)) = child.try_wait() {
                break status.success();
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                // What the readers still had once its pipes closed.
                while let Ok(chunk) = printed.recv_timeout(Duration::from_millis(200)) {
                    output.extend(chunk);
                }
                break false;
            }
        };
        Ran {
            ok,
            output: String::from_utf8_lossy(&output).into_owned(),
        }
    }

    fn json(&self, args: &[&str]) -> Result<Value> {
        // No console window of its own on Windows, as in `run`.
        let mut command = pi_rpc::command(&self.program);
        // Its complaints go to the server's log.
        command
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::inherit());
        let (ok, out) = pi_rpc::output_within(&mut command, CLI_DEADLINE).ok_or_else(|| {
            anyhow!(
                "{} did not answer within {CLI_DEADLINE:?}",
                self.program.display()
            )
        })?;
        if !ok {
            bail!("tailscale {} failed; see the server's log", args[0]);
        }
        serde_json::from_str(&out)
            .with_context(|| format!("tailscale {} did not print JSON", args[0]))
    }
}

/// Where Tailscale's installer puts its CLI on this system.
fn installed_cli() -> Option<PathBuf> {
    if cfg!(windows) {
        let programs = std::env::var_os("ProgramFiles")
            .filter(|programs| !programs.is_empty())
            .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
        Some(programs.join("Tailscale").join("tailscale.exe"))
    } else if cfg!(target_os = "macos") {
        Some(PathBuf::from(
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ))
    } else {
        None
    }
}

/// What phone access still needs from this machine's Tailscale, after
/// running `run` first: `tailscale up` (Connect), or `tailscale serve`
/// (Serve) forwarding HTTPS to `url` (phone access's loopback address,
/// `None` while it doesn't serve).
pub fn phone_setup(run: Option<PhoneRun>, url: Option<&str>) -> PhoneSetup {
    let Ok(tailscale) = Tailscale::find() else {
        return setup(None, None, url, None);
    };
    let failed = match (run, url) {
        (None, _) => None,
        (Some(PhoneRun::Connect), _) => Some(tailscale.run(&["up"])),
        (Some(PhoneRun::Serve), None) => Some(Ran {
            ok: false,
            output: "phone access is not serving yet: switch it on first".into(),
        }),
        (Some(PhoneRun::Serve), Some(url)) => Some(tailscale.run(&["serve", "--bg", url])),
    }
    .filter(|ran| !ran.ok);
    // Read after the step: connecting changes how it stands.
    let status = tailscale.json(&["status", "--json", "--peers=false"]);
    let served = tailscale.json(&["serve", "status", "--json"]).ok();
    match status {
        Ok(status) => setup(Some(&status), served.as_ref(), url, failed),
        // Its daemon not running, say: not connected, and why.
        Err(error) => setup(
            Some(&Value::Null),
            None,
            url,
            failed.or(Some(Ran {
                ok: false,
                output: format!("{error:#}"),
            })),
        ),
    }
}

/// A program's run: whether it succeeded, and what it printed (both
/// streams), or as much as it had printed by its deadline.
struct Ran {
    ok: bool,
    output: String,
}

/// `PhoneSetup` from `tailscale status --json` (`None`: no CLI) and
/// `tailscale serve status --json`, phone access at `url`; `failed`, the
/// step that just failed.
fn setup(
    status: Option<&Value>,
    served: Option<&Value>,
    url: Option<&str>,
    failed: Option<Ran>,
) -> PhoneSetup {
    let Some(status) = status else {
        return PhoneSetup {
            tailscale: TailscaleState::Missing,
            name: None,
            https: false,
            served: false,
            error: None,
            link: None,
            occupied: None,
        };
    };
    let running = status["BackendState"] == "Running";
    let name = status["Self"]["DNSName"]
        .as_str()
        .map(|name| name.trim_end_matches('.'))
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    let https = status["CurrentTailnet"]["MagicDNSEnabled"] == true
        && status["CertDomains"]
            .as_array()
            .is_some_and(|domains| !domains.is_empty());
    let trimmed = |url: &str| url.trim_end_matches('/').to_string();
    // Only `https://<name>/` (port 443) is the phone's address: a site on
    // another port (`:8443`) is the user's own and neither serves phone
    // access nor stands in its way.
    let root = running
        .then_some(name.as_deref())
        .flatten()
        .and_then(|name| Some(&served?["Web"][format!("{name}:443")]["Handlers"]["/"]));
    let proxy = root.and_then(|root| root["Proxy"].as_str());
    let served = proxy.is_some_and(|proxy| url.is_some_and(|url| trimmed(proxy) == trimmed(url)));
    // Something else answers there (another program, a folder, a text):
    // `tailscale serve` for phone access would replace it. Phone access's
    // own earlier forward (the same secret path on a port it no longer
    // uses) is not something else: replacing it is the step.
    let ours = |proxy: &str| {
        let path = |url: &str| trimmed(url).rsplit('/').next().map(str::to_string);
        proxy.starts_with("http://127.0.0.1:") && url.is_some_and(|url| path(proxy) == path(url))
    };
    let occupied = root.filter(|_| !served).and_then(|root| match proxy {
        Some(proxy) => (!ours(proxy)).then(|| proxy.to_string()),
        None => root["Path"]
            .as_str()
            .map(str::to_string)
            .or_else(|| root["Text"].is_string().then(|| "text".to_string())),
    });
    let error = failed.map(|failed| failed.output.trim().to_string());
    let link = error.as_deref().and_then(first_link);
    PhoneSetup {
        tailscale: if running {
            TailscaleState::Running
        } else {
            TailscaleState::Stopped
        },
        name: name.filter(|_| running),
        https,
        served,
        error: error.filter(|error| !error.is_empty()),
        link,
        occupied,
    }
}

/// The first `https://` address in `text`, such as the page `tailscale
/// serve` names when Serve isn't enabled on the tailnet yet.
fn first_link(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|word| word.starts_with("https://"))
        .map(|link| link.trim_end_matches(['.', ',', ')']).to_string())
}

/// This machine, from `tailscale status --json`; why it can't listen.
fn parse_status(status: &Value) -> Result<Status> {
    let state = status["BackendState"].as_str().unwrap_or_default();
    if state != "Running" {
        bail!("Tailscale is not connected here (it is {state:?}); run `tailscale up`");
    }
    let me = &status["Self"];
    let addresses: Vec<IpAddr> = me["TailscaleIPs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|ip| ip.as_str()?.parse().ok())
        .collect();
    if addresses.is_empty() {
        bail!("Tailscale gave this machine no tailnet address");
    }
    let tagged = me["Tags"].as_array().is_some_and(|tags| !tags.is_empty());
    let owner = me["UserID"].as_i64().filter(|_| !tagged);
    let owner_login = owner
        .and_then(|id| status["User"][id.to_string()]["LoginName"].as_str())
        .unwrap_or_default()
        .to_string();
    let name = me["DNSName"]
        .as_str()
        .map(|name| name.trim_end_matches('.'))
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    Ok(Status {
        addresses,
        owner,
        owner_login,
        name,
    })
}

/// A caller, from `tailscale whois --json`.
fn parse_whois(whois: &Value) -> Result<Caller> {
    let user = whois["UserProfile"]["ID"]
        .as_i64()
        .ok_or_else(|| anyhow!("Tailscale did not name the caller's user"))?;
    Ok(Caller {
        user,
        login: whois["UserProfile"]["LoginName"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        node: whois["Node"]["ComputedName"]
            .as_str()
            .or_else(|| whois["Node"]["Name"].as_str())
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_string(),
        tagged: whois["Node"]["Tags"]
            .as_array()
            .is_some_and(|tags| !tags.is_empty()),
    })
}

impl Policy {
    /// For this machine's `status`. A tagged machine without
    /// `allow_identified` would let in nobody, so it refuses to listen.
    pub fn new(status: &Status, allow_identified: bool) -> Result<Self> {
        if status.owner.is_none() && !allow_identified {
            bail!(
                "this machine is tagged in Tailscale, so it has no owner to let in; add \
                 --tailnet-allow-identified and limit who reaches the port with your tailnet's \
                 access rules"
            );
        }
        Ok(Self {
            owner: status.owner,
            allow_identified,
        })
    }

    /// Whether `caller` may connect; why not.
    pub fn admits(&self, caller: &Caller) -> Result<(), String> {
        if self.allow_identified {
            return Ok(());
        }
        if caller.tagged {
            return Err(format!(
                "{} is a tagged machine; only this machine's owner may connect",
                caller.node
            ));
        }
        if !self.is_owner(caller) {
            return Err(format!(
                "{} is not this machine's owner in Tailscale",
                caller.login
            ));
        }
        Ok(())
    }

    /// Whether `caller` is this machine's owner, from an untagged device:
    /// whom `--tailnet-allow-identified` doesn't need to let in.
    pub fn is_owner(&self, caller: &Caller) -> bool {
        !caller.tagged && Some(caller.user) == self.owner
    }

    /// Who it lets in, for the log.
    pub fn describe(&self) -> String {
        if self.allow_identified {
            "tailnet: letting in anyone Tailscale identifies".into()
        } else {
            "tailnet: letting in only this machine's owner".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status(tags: Value) -> Value {
        json!({
            "BackendState": "Running",
            "Self": {"UserID": 7, "Tags": tags, "TailscaleIPs": ["100.101.1.2", "fd7a:115c:a1e0::2"]},
            "User": {"7": {"ID": 7, "LoginName": "me@example.com"}}
        })
    }

    fn caller(user: i64, tags: Value) -> Caller {
        parse_whois(&json!({
            "Node": {"ComputedName": "laptop", "Name": "laptop.tail.ts.net.", "Tags": tags},
            "UserProfile": {"ID": user, "LoginName": format!("user{user}@example.com")}
        }))
        .unwrap()
    }

    #[test]
    fn the_status_gives_the_addresses_and_owner_of_an_untagged_machine() {
        let parsed = parse_status(&status(json!(null))).unwrap();
        assert_eq!(parsed.addresses.len(), 2);
        assert_eq!(parsed.owner, Some(7));
        assert_eq!(parsed.owner_login, "me@example.com");
        assert_eq!(
            parse_status(&status(json!(["tag:server"]))).unwrap().owner,
            None
        );
        let stopped = json!({"BackendState": "Stopped", "Self": {}});
        assert!(
            parse_status(&stopped)
                .unwrap_err()
                .to_string()
                .contains("tailscale up")
        );
    }

    #[test]
    fn the_status_names_the_machine_by_its_magicdns_name() {
        let mut named = status(json!(null));
        assert_eq!(parse_status(&named).unwrap().name, None);
        assert_eq!(parse_status(&named).unwrap().machine(), None);
        named["Self"]["DNSName"] = json!("box.tail1234.ts.net.");
        // Its OS hostname is not its Tailscale machine name.
        named["Self"]["HostName"] = json!("gentleman");
        let parsed = parse_status(&named).unwrap();
        assert_eq!(parsed.name.as_deref(), Some("box.tail1234.ts.net"));
        assert_eq!(parsed.machine(), Some("box"));
        named["Self"]["DNSName"] = json!("");
        assert_eq!(parse_status(&named).unwrap().name, None);
    }

    #[test]
    fn only_the_owner_from_an_untagged_machine_gets_in_by_default() {
        let owned = Policy::new(&parse_status(&status(json!(null))).unwrap(), false).unwrap();
        assert!(owned.admits(&caller(7, json!(null))).is_ok());
        assert!(owned.admits(&caller(8, json!(null))).is_err());
        assert!(owned.admits(&caller(7, json!(["tag:ci"]))).is_err());

        let open = Policy::new(&parse_status(&status(json!(null))).unwrap(), true).unwrap();
        assert!(open.admits(&caller(8, json!(["tag:ci"]))).is_ok());
    }

    #[test]
    fn a_tagged_machine_listens_only_when_told_whom_to_let_in() {
        let tagged = parse_status(&status(json!(["tag:server"]))).unwrap();
        assert!(Policy::new(&tagged, false).is_err());
        assert!(Policy::new(&tagged, true).is_ok());
    }

    #[test]
    fn a_caller_is_named_by_its_machine_without_the_trailing_dot() {
        let whois = json!({"Node": {"Name": "laptop.tail.ts.net."}, "UserProfile": {"ID": 1}});
        assert_eq!(parse_whois(&whois).unwrap().node, "laptop.tail.ts.net");
        assert!(parse_whois(&json!({"Node": {}})).is_err());
    }

    /// Each step phone access needs, read from what Tailscale prints: its
    /// CLI, connected, MagicDNS with HTTPS certificates, and `serve`
    /// forwarding to phone access (a trailing slash aside).
    #[test]
    fn phone_setup_reads_each_step_from_tailscale() {
        use pi_rpc::remote::relay::TailscaleState;
        let url = "http://127.0.0.1:47472/abc";
        assert_eq!(
            super::setup(None, None, Some(url), None).tailscale,
            TailscaleState::Missing
        );
        let stopped = serde_json::json!({"BackendState": "NeedsLogin", "Self": {"DNSName": ""}});
        let stopped = super::setup(Some(&stopped), None, Some(url), None);
        assert_eq!(stopped.tailscale, TailscaleState::Stopped);
        assert_eq!(
            (stopped.name, stopped.https, stopped.served),
            (None, false, false)
        );
        let status = |https: bool| {
            serde_json::json!({
                "BackendState": "Running",
                "Self": {"DNSName": "desk.tail1234.ts.net."},
                "CurrentTailnet": {"MagicDNSEnabled": true},
                "CertDomains": if https { serde_json::json!(["desk.tail1234.ts.net"]) } else { serde_json::Value::Null },
            })
        };
        let served = serde_json::json!({"Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47472/abc/"}}}}});
        let ready = super::setup(Some(&status(true)), Some(&served), Some(url), None);
        assert_eq!(ready.tailscale, TailscaleState::Running);
        assert_eq!(ready.name.as_deref(), Some("desk.tail1234.ts.net"));
        assert!(ready.https && ready.served);
        assert_eq!(ready.error, None);
        let no_https = super::setup(
            Some(&status(false)),
            Some(&serde_json::json!({})),
            Some(url),
            None,
        );
        assert!(!no_https.https && !no_https.served);
        assert_eq!(ready.occupied, None);
        let elsewhere = serde_json::json!({"Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}}});
        let elsewhere = super::setup(Some(&status(true)), Some(&elsewhere), Some(url), None);
        assert!(!elsewhere.served);
        assert_eq!(elsewhere.occupied.as_deref(), Some("http://127.0.0.1:3000"));
        // A folder or a text served there is in the way too.
        let root = |handler: serde_json::Value| {
            let served = serde_json::json!({"Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": handler}}}});
            super::setup(Some(&status(true)), Some(&served), Some(url), None).occupied
        };
        assert_eq!(
            root(serde_json::json!({"Path": "/srv/site"})).as_deref(),
            Some("/srv/site")
        );
        assert_eq!(
            root(serde_json::json!({"Text": "hi"})).as_deref(),
            Some("text")
        );
        // Phone access's own forward from a port it no longer uses is
        // replaced as the step, not reported as someone else's.
        assert_eq!(
            root(serde_json::json!({"Proxy": "http://127.0.0.1:40000/abc"})),
            None
        );
        assert!(!super::setup(Some(&status(true)), Some(&served), None, None).served);
        // Another port is not the phone's address: neither served nor in
        // the way.
        for proxy in ["http://127.0.0.1:47472/abc/", "http://127.0.0.1:3000"] {
            let other_port = serde_json::json!({"Web": {"desk.tail1234.ts.net:8443": {"Handlers": {"/": {"Proxy": proxy}}}}});
            let other_port = super::setup(Some(&status(true)), Some(&other_port), Some(url), None);
            assert!(!other_port.served, "{proxy}");
            assert_eq!(other_port.occupied, None, "{proxy}");
        }
    }

    /// A failed `tailscale serve` keeps what it said, and the page it named
    /// to enable Serve.
    #[test]
    fn a_failed_serve_keeps_its_reason_and_link() {
        let status =
            serde_json::json!({"BackendState": "Running", "Self": {"DNSName": "desk.ts.net."}});
        let failed = super::Ran {
            ok: false,
            output: "Serve is not enabled on your tailnet.
To enable, visit:

         https://login.tailscale.com/f/serve?node=n1
"
            .into(),
        };
        let setup = super::setup(
            Some(&status),
            None,
            Some("http://127.0.0.1:1/a"),
            Some(failed),
        );
        assert!(setup.error.unwrap().starts_with("Serve is not enabled"));
        assert_eq!(
            setup.link.as_deref(),
            Some("https://login.tailscale.com/f/serve?node=n1")
        );
    }
}
