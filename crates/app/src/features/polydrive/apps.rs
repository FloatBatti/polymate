//! The apps installed on this computer, by the name their menu shows, and
//! opening one: the Start menu on Windows (`Get-StartApps`, packaged apps
//! included, in the system's language), the Applications folders on macOS,
//! the desktop entries on Linux. Only an entry of that list ever opens, with
//! no arguments.

use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    /// What opens it: an app id (Windows), a bundle's path (macOS), a
    /// desktop entry's id (Linux).
    id: String,
}

#[cfg(test)]
impl Installed {
    /// An app by that name, that nothing opens.
    pub fn named(name: &str) -> Self {
        Self {
            name: name.into(),
            id: String::new(),
        }
    }
}

/// Blocking: about a second on Windows.
pub fn list() -> Vec<Installed> {
    let mut apps = native::list();
    apps.retain(|app| !app.name.trim().is_empty() && !app.id.is_empty());
    apps.dedup();
    apps
}

/// Start `app`, detached from Polymate.
pub fn open(app: &Installed) -> Result<(), String> {
    native::command(&app.id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(windows)]
mod native {
    use super::{Command, Installed};

    pub fn list() -> Vec<Installed> {
        let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; \
                      ConvertTo-Json -Compress @(Get-StartApps)";
        let output = pi_rpc::command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output();
        output
            .map(|output| parse(&output.stdout))
            .unwrap_or_default()
    }

    pub(super) fn parse(json: &[u8]) -> Vec<Installed> {
        let listed: serde_json::Value = serde_json::from_slice(json).unwrap_or_default();
        listed
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|app| {
                let id = app["AppID"].as_str()?;
                // Web links of the Start menu aren't apps.
                (!id.contains("://")).then(|| Installed {
                    name: app["Name"].as_str().unwrap_or_default().to_string(),
                    id: id.to_string(),
                })
            })
            .collect()
    }

    pub fn command(id: &str) -> Command {
        let mut command = pi_rpc::command("explorer.exe");
        command.arg(format!("shell:AppsFolder\\{id}"));
        command
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::{Command, Installed};

    pub fn list() -> Vec<Installed> {
        let mut folders: Vec<std::path::PathBuf> = [
            "/Applications",
            "/Applications/Utilities",
            "/System/Applications",
            "/System/Applications/Utilities",
        ]
        .map(Into::into)
        .into();
        folders.extend(dirs::home_dir().map(|home| home.join("Applications")));
        folders
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flat_map(|entries| entries.flatten())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "app"))
            .filter_map(|path| {
                Some(Installed {
                    name: path.file_stem()?.to_string_lossy().into_owned(),
                    id: path.to_string_lossy().into_owned(),
                })
            })
            .collect()
    }

    pub fn command(id: &str) -> Command {
        let mut command = Command::new("/usr/bin/open");
        command.arg(id);
        command
    }
}

#[cfg(target_os = "linux")]
mod native {
    use super::{Command, Installed};

    pub fn list() -> Vec<Installed> {
        let data = std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|dirs| !dirs.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut folders: Vec<std::path::PathBuf> = dirs::data_dir()
            .map(|dir| dir.join("applications"))
            .into_iter()
            .collect();
        folders.extend(
            data.split(':')
                .map(|dir| std::path::Path::new(dir).join("applications")),
        );
        let language = std::env::var("LANG").unwrap_or_default();
        let language = language
            .split(['_', '.'])
            .next()
            .unwrap_or_default()
            .to_string();
        folders
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flat_map(|entries| entries.flatten())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "desktop"))
            .filter_map(|path| {
                let entry = std::fs::read_to_string(&path).ok()?;
                Some(Installed {
                    name: name(&entry, &language)?,
                    id: path.file_stem()?.to_string_lossy().into_owned(),
                })
            })
            .collect()
    }

    /// The name a desktop entry shows in `language`; none when it isn't an
    /// app a menu shows.
    pub(super) fn name(entry: &str, language: &str) -> Option<String> {
        let main = entry
            .lines()
            .skip_while(|line| line.trim() != "[Desktop Entry]")
            .skip(1)
            .take_while(|line| !line.starts_with('['));
        let value = |key: &str| {
            main.clone()
                .filter_map(|line| line.split_once('='))
                .find(|(k, _)| k.trim() == key)
                .map(|(_, value)| value.trim().to_string())
        };
        if value("Type").is_some_and(|kind| kind != "Application")
            || ["NoDisplay", "Hidden"]
                .iter()
                .any(|key| value(key).as_deref() == Some("true"))
        {
            return None;
        }
        value(&format!("Name[{language}]")).or_else(|| value("Name"))
    }

    pub fn command(id: &str) -> Command {
        let mut command = Command::new("gtk-launch");
        command.arg(id);
        command
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn the_start_menus_apps_are_read_without_its_links() {
        let json = r#"[{"Name":"Calculadora","AppID":"Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"},{"Name":"Help","AppID":"https://example.com/"}]"#;
        let apps = super::native::parse(json.as_bytes());
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Calculadora");
        assert!(super::native::parse(b"not json").is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_desktop_entry_gives_its_name_in_the_systems_language() {
        let entry = "[Desktop Entry]\nType=Application\nName=Text Editor\nName[es]=Editor de texto\n[Desktop Action new]\nName=New\n";
        let name = super::native::name;
        assert_eq!(name(entry, "es").as_deref(), Some("Editor de texto"));
        assert_eq!(name(entry, "de").as_deref(), Some("Text Editor"));
        assert_eq!(
            name(&format!("{entry}NoDisplay=true"), "es").as_deref(),
            Some("Editor de texto")
        );
        assert_eq!(
            name("[Desktop Entry]\nName=X\nNoDisplay=true\n", "es"),
            None
        );
    }
}
