//! Short spoken answers with the system's own voice, on this computer: no
//! network and no key. Windows speaks through `System.Speech` in the
//! system's PowerShell, macOS through `say`, Linux through `spd-say` or
//! `espeak-ng`, whichever is installed. The text always travels through the
//! player's stdin, never as an argument, so no quote in it reaches a command
//! line.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, Stdio};

/// The most characters spoken at once; the rest is cut.
pub const MAX_CHARS: usize = 400;

/// What the Windows player reads its language from.
#[cfg(any(windows, test))]
const LANGUAGE_ENV: &str = "POLYMATE_SPEAK_LANGUAGE";

/// Reads UTF-8 text from stdin and speaks it with the first enabled voice of
/// the language in `POLYMATE_SPEAK_LANGUAGE` (`es` matches `es-ES`, `es-MX`…),
/// else the default voice. Single quotes only: it is one argument.
#[cfg(any(windows, test))]
const WINDOWS_SCRIPT: &str = "Add-Type -AssemblyName System.Speech; \
$bytes = New-Object System.IO.MemoryStream; \
[Console]::OpenStandardInput().CopyTo($bytes); \
$text = [System.Text.Encoding]::UTF8.GetString($bytes.ToArray()); \
$voice = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
$code = $env:POLYMATE_SPEAK_LANGUAGE; \
if ($code) { \
$match = $voice.GetInstalledVoices() | Where-Object { $_.Enabled -and ($_.VoiceInfo.Culture.Name -eq $code -or $_.VoiceInfo.Culture.Name -like ($code + '-*')) } | Select-Object -First 1; \
if ($match) { $voice.SelectVoice($match.VoiceInfo.Name) } \
}; \
$voice.SetOutputToDefaultAudioDevice(); \
$voice.Speak($text)";

/// A text being spoken. Dropping it stops the voice at once.
pub struct Speaking {
    child: Child,
}

impl Speaking {
    /// Whether it ended (or failed); never waits.
    pub fn done(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Speaking {
    /// Kills the player and what it started; one that already ended was
    /// reaped by [`Speaking::done`] or is reaped here.
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            pi_rpc::kill_tree(&mut self.child);
        }
    }
}

/// Say `text` aloud, cut to [`MAX_CHARS`], with a voice of `language` (the
/// app's interface language code: `es`, `en`, `pt-BR`…) when one is
/// installed (macOS always uses the default voice). Returns at once; the
/// voice goes on until it ends or the [`Speaking`] is dropped. Fails with
/// `InvalidInput` for a blank text and `NotFound` when this computer has no
/// player.
pub fn speak(text: &str, language: &str) -> std::io::Result<Speaking> {
    let text = cut(text);
    if text.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "nothing to say",
        ));
    }
    let plan = plan(language).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no system voice was found")
    })?;
    start(&plan, &text)
}

/// The text as spoken: control characters (line breaks too) as spaces,
/// trimmed, at most [`MAX_CHARS`] characters.
fn cut(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text: String = text.trim().chars().take(MAX_CHARS).collect();
    text.trim_end().to_string()
}

/// A language code fit to pass on (`es`, `pt-BR`), or `None`.
fn code(language: &str) -> Option<&str> {
    let language = language.trim();
    let mut chars = language.chars();
    let fits = (1..=12).contains(&language.len())
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-');
    fits.then_some(language)
}

/// How a player is started.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Plan {
    program: PathBuf,
    args: Vec<String>,
    /// Set for the player, empty values included.
    env: Vec<(&'static str, String)>,
}

#[cfg(windows)]
fn plan(language: &str) -> Option<Plan> {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    Some(windows_plan(root, language))
}

#[cfg(target_os = "macos")]
fn plan(_language: &str) -> Option<Plan> {
    Some(macos_plan())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn plan(language: &str) -> Option<Plan> {
    linux_plan(language, pi_rpc::find_program)
}

/// The system's own PowerShell (not one on PATH), hidden, with no profile.
/// The language goes in the environment, set even when empty so an
/// inherited value never counts.
#[cfg(any(windows, test))]
fn windows_plan(system_root: PathBuf, language: &str) -> Plan {
    Plan {
        program: system_root
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe"),
        args: [
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            WINDOWS_SCRIPT,
        ]
        .map(String::from)
        .to_vec(),
        env: vec![(LANGUAGE_ENV, code(language).unwrap_or_default().to_string())],
    }
}

/// `say` reading the text from stdin, with the default voice: its `-v`
/// takes a voice's name, not a language.
#[cfg(any(target_os = "macos", test))]
fn macos_plan() -> Plan {
    Plan {
        program: PathBuf::from("/usr/bin/say"),
        args: vec!["-f".into(), "-".into()],
        env: Vec::new(),
    }
}

/// `spd-say` (Speech Dispatcher, the desktop's own) waiting until it is
/// said, else `espeak-ng`; `None` with neither.
#[cfg(any(not(any(windows, target_os = "macos")), test))]
fn linux_plan(language: &str, find: impl Fn(&str) -> Option<PathBuf>) -> Option<Plan> {
    let code = code(language);
    if let Some(program) = find("spd-say") {
        let mut args = vec!["-w".to_string(), "-e".to_string()];
        if let Some(code) = code {
            args.extend(["-l".to_string(), code.to_string()]);
        }
        return Some(Plan {
            program,
            args,
            env: Vec::new(),
        });
    }
    let program = find("espeak-ng")?;
    let mut args = vec!["--stdin".to_string()];
    if let Some(code) = code {
        args.extend(["-v".to_string(), code.to_ascii_lowercase()]);
    }
    Some(Plan {
        program,
        args,
        env: Vec::new(),
    })
}

/// Start the player and hand it `text` on stdin, closed after it.
fn start(plan: &Plan, text: &str) -> std::io::Result<Speaking> {
    let mut command = pi_rpc::command(&plan.program);
    command
        .args(&plan.args)
        .envs(plan.env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Its own process group, so a stop ends what it started too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    // Ends with the app at the latest (Windows; elsewhere a no-op).
    pi_rpc::contain(&child);
    let stdin = child.stdin.take();
    // From here a failure drops it, which stops the player.
    let speaking = Speaking { child };
    let mut stdin = stdin.ok_or_else(|| std::io::Error::other("the player has no input pipe"))?;
    stdin.write_all(text.as_bytes())?;
    drop(stdin);
    Ok(speaking)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;

    const TRICKY: &str = "it's \"quoted\"; $(rm -rf /) `whoami` & echo";

    #[test]
    fn cuts_to_400_characters_without_breaking_one() {
        assert_eq!(cut(&"a".repeat(500)).chars().count(), MAX_CHARS);
        assert_eq!(
            cut(&format!("\n  {}", "a".repeat(500))),
            "a".repeat(MAX_CHARS)
        );
        let accented = cut(&"ñé".repeat(300));
        assert_eq!(accented.chars().count(), MAX_CHARS);
        assert!(accented.starts_with("ñéñé"));
        assert_eq!(cut("short"), "short");
        assert_eq!(cut("one\nline\r\ttwo  "), "one line  two");
        assert_eq!(cut(" \n\t "), "");
    }

    #[test]
    fn a_blank_text_says_nothing() {
        let error = speak("  \n", "en").err().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn only_a_language_code_is_passed_on() {
        assert_eq!(code("es"), Some("es"));
        assert_eq!(code(" pt-BR "), Some("pt-BR"));
        for bad in ["", "-es", "es'; rm", "es es", "1en", "a-very-long-code"] {
            assert_eq!(code(bad), None, "{bad}");
        }
    }

    #[test]
    fn windows_uses_the_system_powershell_hidden_with_the_text_on_stdin() {
        let plan = windows_plan(PathBuf::from("C:\\Windows"), "es");
        assert_eq!(
            plan.program,
            Path::new("C:\\Windows")
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        );
        assert_eq!(
            plan.args[..5],
            [
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command"
            ]
        );
        let script = &plan.args[5];
        assert!(script.contains("System.Speech.Synthesis.SpeechSynthesizer"));
        assert!(script.contains("OpenStandardInput"));
        assert!(script.contains("$env:POLYMATE_SPEAK_LANGUAGE"));
        // One argument whatever the quoting: no double quote inside.
        assert!(!script.contains('"'));
        assert_eq!(plan.env, vec![(LANGUAGE_ENV, "es".to_string())]);
        // A language that is not a code is not passed, and clears an
        // inherited one.
        let plan = windows_plan(PathBuf::from("C:\\Windows"), "es'; Remove-Item");
        assert_eq!(plan.env, vec![(LANGUAGE_ENV, String::new())]);
    }

    #[test]
    fn macos_says_stdin_with_the_default_voice() {
        let plan = macos_plan();
        assert_eq!(plan.program, Path::new("/usr/bin/say"));
        assert_eq!(plan.args, ["-f", "-"]);
    }

    #[test]
    fn linux_prefers_speech_dispatcher_then_espeak() {
        let both = |name: &str| Some(PathBuf::from(format!("/usr/bin/{name}")));
        let plan = linux_plan("es", both).unwrap();
        assert_eq!(plan.program, Path::new("/usr/bin/spd-say"));
        assert_eq!(plan.args, ["-w", "-e", "-l", "es"]);

        let espeak = |name: &str| (name == "espeak-ng").then(|| PathBuf::from("/bin/espeak-ng"));
        let plan = linux_plan("pt-BR", espeak).unwrap();
        assert_eq!(plan.program, Path::new("/bin/espeak-ng"));
        assert_eq!(plan.args, ["--stdin", "-v", "pt-br"]);
        assert_eq!(linux_plan("$(x)", espeak).unwrap().args, ["--stdin"]);

        assert_eq!(linux_plan("es", |_: &str| None), None);
    }

    /// A player that is `node -e <script> <args>`; `None` without Node.
    fn node_plan(script: &str, args: &[&Path]) -> Option<Plan> {
        let Some(node) = pi_rpc::find_program("node") else {
            eprintln!("skipped: Node.js is not on PATH");
            return None;
        };
        let mut all = vec!["-e".to_string(), script.to_string()];
        all.extend(args.iter().map(|arg| arg.display().to_string()));
        Some(Plan {
            program: node,
            args: all,
            env: Vec::new(),
        })
    }

    fn wait_done(speaking: &mut Speaking) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !speaking.done() {
            assert!(Instant::now() < deadline, "the player never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn the_text_arrives_whole_on_stdin_and_the_player_ends() {
        let dir = std::env::temp_dir().join(format!("polymate-speak-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("said.txt");
        let Some(plan) = node_plan(
            "let s='';process.stdin.setEncoding('utf8');\
             process.stdin.on('data',d=>s+=d).on('end',()=>require('fs').writeFileSync(process.argv[1],s))",
            &[&out],
        ) else {
            return;
        };
        let text = format!("{TRICKY} ñandú");
        let mut speaking = start(&plan, &text).unwrap();
        wait_done(&mut speaking);
        assert!(speaking.done());
        assert_eq!(std::fs::read_to_string(&out).unwrap(), text);
        drop(speaking);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dropping_it_stops_a_player_that_would_go_on() {
        let Some(plan) = node_plan("process.stdin.resume(); setInterval(() => {}, 1000)", &[])
        else {
            return;
        };
        let mut speaking = start(&plan, "hello").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!speaking.done());
        let began = Instant::now();
        drop(speaking);
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    #[ignore = "speaks through the speakers"]
    fn says_a_short_text_aloud() {
        let mut speaking = speak("Polymate can speak.", "en").unwrap();
        wait_done(&mut speaking);
    }
}
