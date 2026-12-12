//! Artifacts: the html pages the agent named (or the panel's "Save as
//! artifact" kept), listed from the app's data folder
//! (`crate::features::genui::artifacts`) in a tab of their own. From here one
//! opens at full size in that tab, with its versions (an older one can be
//! restored as the latest), and is renamed, deleted, exported as a standalone
//! `.html` file or sent to an agent to keep working on. The tab is called
//! after the artifact it shows and is saved with it.
//!
//! Every read and write is blocking file work: it runs on the background
//! executor and the screen updates when it is done.

mod view;

use std::path::{Path, PathBuf};

use gentle_core::genui::artifact::{Meta, STORAGE_SHIM};
use gentle_core::genui::html::HtmlSpec;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use serde_json::Value;

use crate::features::genui::{DiagramEvent, HtmlView, artifacts, store};
use crate::shared::language;

pub enum ArtifactsEvent {
    /// What the tab shows changed (the list, an artifact, or its name):
    /// [`ArtifactsView::title`] and [`ArtifactsView::opened`] say what.
    Shown,
    /// Start an agent tab with this prompt.
    Run(String),
    /// Open this URL in the in-app browser (the user confirmed the page's
    /// link).
    OpenWeb(String),
}

/// What an agent is asked when an artifact is sent to it. `{name}` is the
/// artifact's name, `{name_json}` the same as a JSON string and `{path}`
/// its latest version's spec file. Agent prompts stay in English.
const SEND_PROMPT: &str = "Keep working on the artifact named \"{name}\". \
Its latest version's spec (a gentle_ui html spec) is in {path}: read it first. \
To update the artifact, show the page again with your panels tool (gentle_ui; \
mcp__polymate__ui in Claude Code), kind html, \
with \"artifact\": {name_json} in the spec; that saves the new page as the \
artifact's next version.";

/// What an exported page starts from: it follows the system's light or dark
/// scheme, as in the app; the page's own styles override it.
const EXPORT_CSS: &str = ":root{color-scheme:light dark}";

/// The artifact on screen, at version `number`.
struct Open {
    meta: Meta,
    number: u32,
    /// `None` while the version is read.
    page: Option<Entity<HtmlView>>,
    _page: Option<Subscription>,
}

pub struct ArtifactsView {
    /// The app's data folder; `None` when there is none.
    dir: Option<PathBuf>,
    /// `None` while the list is read.
    list: Option<Vec<Meta>>,
    open: Option<Open>,
    /// The artifact being renamed (its id) and its field.
    renaming: Option<(String, Entity<InputState>, Subscription)>,
    /// The artifact whose delete waits for a confirmation (its id).
    removing: Option<String>,
    /// The last action's outcome (`Err`: it failed).
    notice: Option<Result<String, String>>,
    /// Its tab is on screen with nothing over it: the page's web view, drawn
    /// above everything else, hides otherwise.
    web_shown: bool,
    focus: FocusHandle,
    _load: Task<()>,
    _work: Task<()>,
    _changes: Subscription,
}

impl EventEmitter<ArtifactsEvent> for ArtifactsView {}

impl Focusable for ArtifactsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ArtifactsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            dir: store::dir(cx),
            list: None,
            open: None,
            renaming: None,
            removing: None,
            notice: None,
            // The workspace says when its tab is on screen.
            web_shown: false,
            focus: cx.focus_handle(),
            _load: Task::ready(()),
            _work: Task::ready(()),
            _changes: cx.observe_global::<artifacts::Changes>(Self::refresh),
        };
        this.reload(cx);
        this
    }

    /// What its tab is called: the artifact open, or "Artifacts".
    pub fn title(&self, cx: &App) -> SharedString {
        match &self.open {
            Some(open) => open.meta.name.clone().into(),
            None => language::text(cx, "artifacts.header.title").into(),
        }
    }

    /// The artifact open: its folder, whose name is its id
    /// ([`Self::open_artifact`] opens it again), and its name.
    pub fn opened(&self) -> Option<(PathBuf, String)> {
        let open = self.open.as_ref()?;
        let folder = self.folder()?.join(&open.meta.id);
        Some((folder, open.meta.name.clone()))
    }

    /// Whether its tab is on screen with nothing over it.
    pub fn set_web_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.web_shown = shown;
        if let Some(page) = self.open.as_ref().and_then(|open| open.page.as_ref()) {
            page.update(cx, |page, cx| page.set_obscured(!shown, cx));
        }
    }

    /// The open artifact's page ([`HtmlView::page_state`]).
    #[cfg(test)]
    pub(crate) fn page_state(&self, cx: &App) -> Option<(EntityId, bool, u64)> {
        self.open.as_ref()?.page.as_ref()?.read(cx).page_state(cx)
    }

    /// The folder the artifacts are kept in.
    fn folder(&self) -> Option<PathBuf> {
        self.dir.as_deref().map(artifacts::root)
    }

    /// Show the artifacts' folder in the system's file manager.
    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder() else { return };
        // Nothing made it yet when no artifact was ever kept.
        match std::fs::create_dir_all(&folder) {
            Ok(()) => cx.open_with_system(&folder),
            Err(error) => {
                let error = format!("{}: {error}", folder.display());
                self.failed("artifacts.error.folder_prefix", error, cx);
            }
        }
    }

    /// The artifacts changed, here, in another tab or by an agent: read again
    /// what is on screen. The open page keeps running; its name and versions
    /// follow, and one deleted elsewhere goes back to the list.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let (Some(dir), Some(open)) = (self.dir.clone(), &self.open) else {
            self.reload(cx);
            return;
        };
        let id = open.meta.id.clone();
        self._load = cx.spawn(async move |this, cx| {
            let (id, read, gone) = cx
                .background_executor()
                .spawn(async move {
                    let read = artifacts::read(&dir, &id);
                    let gone = read.is_err() && !artifacts::exists(&dir, &id);
                    (id, read, gone)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(open) = this.open.as_mut().filter(|open| open.meta.id == id) else {
                    return;
                };
                if let Ok(meta) = read {
                    open.meta = meta;
                    cx.emit(ArtifactsEvent::Shown);
                    cx.notify();
                } else if gone {
                    this.gone(cx);
                }
            });
        });
    }

    /// The artifact to show was deleted: the list, saying so.
    fn gone(&mut self, cx: &mut Context<Self>) {
        self.back(cx);
        self.notice = Some(Err(language::text(cx, "artifacts.error.gone")));
    }

    /// Read the list again.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else {
            self.list = Some(Vec::new());
            self.notice = Some(Err(language::text(cx, "artifacts.error.no_folder")));
            cx.notify();
            return;
        };
        self._load = cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async move { artifacts::list(&dir) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.list = Some(list);
                cx.notify();
            });
        });
    }

    fn failed(&mut self, prefix: &'static str, error: String, cx: &mut Context<Self>) {
        self.notice = Some(Err(format!("{} {error}", language::text(cx, prefix))));
        cx.notify();
    }

    /// Show artifact `id`, its latest version. `name` is what the tab is
    /// called until it is read.
    pub fn open_artifact(&mut self, id: &str, name: Option<String>, cx: &mut Context<Self>) {
        if self.dir.is_none() {
            return;
        }
        let name = name.unwrap_or_else(|| language::text(cx, "artifacts.header.title"));
        self.open = Some(Open {
            meta: Meta::new(id, &name, 0),
            number: 1,
            page: None,
            _page: None,
        });
        self.open(id.to_string(), None, cx);
    }

    /// Show artifact `id` at version `number` (`None`: its latest).
    fn open(&mut self, id: String, number: Option<u32>, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else { return };
        self.renaming = None;
        self.removing = None;
        self.notice = None;
        // The list's row stands in while the artifact is read again.
        if let Some(meta) = self
            .list
            .iter()
            .flatten()
            .find(|meta| meta.id == id)
            .cloned()
            .or_else(|| self.open.as_ref().map(|open| open.meta.clone()))
            .filter(|meta| meta.id == id)
        {
            let shown = number
                .or_else(|| meta.latest().map(|v| v.number))
                .unwrap_or(1);
            self.open = Some(Open {
                meta,
                number: shown,
                page: None,
                _page: None,
            });
        }
        self._work = cx.spawn(async move |this, cx| {
            let (read, gone) = cx
                .background_executor()
                .spawn(async move {
                    let read = (|| {
                        let meta = artifacts::read(&dir, &id)?;
                        let number = number
                            .or_else(|| meta.latest().map(|v| v.number))
                            .ok_or_else(|| format!("{id} has no versions"))?;
                        let spec = artifacts::version(&dir, &id, number)?;
                        Ok::<_, String>((meta, number, spec))
                    })();
                    let gone = read.is_err() && !artifacts::exists(&dir, &id);
                    (read, gone)
                })
                .await;
            let _ = this.update(cx, |this, cx| match read {
                Ok((meta, number, spec)) => this.show(meta, number, spec, cx),
                Err(_) if gone => this.gone(cx),
                Err(error) => {
                    this.back(cx);
                    this.failed("artifacts.error.open_prefix", error, cx);
                }
            });
        });
        cx.emit(ArtifactsEvent::Shown);
        cx.notify();
    }

    /// Put version `number`'s page on screen, in a view of its own.
    fn show(&mut self, meta: Meta, number: u32, spec: Value, cx: &mut Context<Self>) {
        let page = cx.new(|cx| HtmlView::artifact(&meta, number, spec, cx));
        page.update(cx, |page, cx| {
            page.set_obscured(!self.web_shown, cx);
            page.set_expanded(true, cx);
        });
        let subscription = cx.subscribe(&page, |this, _, event: &DiagramEvent, cx| match event {
            // Esc inside the page.
            DiagramEvent::Collapse => this.back(cx),
            DiagramEvent::Notice(notice) => {
                this.notice = Some(notice.clone());
                cx.notify();
            }
            DiagramEvent::OpenWeb(url) => cx.emit(ArtifactsEvent::OpenWeb(url.clone())),
            _ => {}
        });
        self.open = Some(Open {
            meta,
            number,
            page: Some(page),
            _page: Some(subscription),
        });
        cx.emit(ArtifactsEvent::Shown);
        cx.notify();
    }

    /// Back to the list, read again (a restore changed it).
    fn back(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.notice = None;
        self.reload(cx);
        cx.emit(ArtifactsEvent::Shown);
        cx.notify();
    }

    /// Show the open artifact's version `number`.
    fn select_version(&mut self, number: u32, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            let id = open.meta.id.clone();
            self.open(id, Some(number), cx);
        }
    }

    /// Make the version on screen the latest again, and show it.
    fn restore(&mut self, cx: &mut Context<Self>) {
        let (Some(dir), Some(open)) = (self.dir.clone(), &self.open) else {
            return;
        };
        let id = open.meta.id.clone();
        let number = open.number;
        self._work = cx.spawn(async move |this, cx| {
            let restored = cx
                .background_executor()
                .spawn(async move { artifacts::restore(&dir, &id, number) })
                .await;
            let _ = this.update(cx, |this, cx| match restored {
                Ok(saved) => {
                    artifacts::changed(cx);
                    this.open(saved.meta.id, None, cx);
                }
                Err(error) => this.failed("artifacts.error.restore_prefix", error, cx),
            });
        });
    }

    fn start_rename(&mut self, meta: &Meta, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(meta.name.clone()));
        input.update(cx, |state, cx| state.focus(window, cx));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.finish_rename(true, window, cx),
                InputEvent::Blur => this.finish_rename(false, window, cx),
                _ => {}
            });
        self.removing = None;
        self.renaming = Some((meta.id.clone(), input, subscription));
        cx.notify();
    }

    fn finish_rename(&mut self, keep: bool, _: &mut Window, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.renaming.take() else {
            return;
        };
        let name = input.read(cx).value().trim().to_string();
        let unchanged = self
            .list
            .iter()
            .flatten()
            .any(|meta| meta.id == id && meta.name == name);
        if keep && !name.is_empty() && !unchanged {
            self.rename(id, name, cx);
        }
        cx.notify();
    }

    fn rename(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else { return };
        self._work = cx.spawn(async move |this, cx| {
            let renamed = cx
                .background_executor()
                .spawn(async move { artifacts::rename(&dir, &id, &name) })
                .await;
            let _ = this.update(cx, |this, cx| match renamed {
                Ok(_) => {
                    this.notice = None;
                    artifacts::changed(cx);
                }
                Err(error) => this.failed("artifacts.error.rename_prefix", error, cx),
            });
        });
    }

    fn ask_delete(&mut self, id: String, cx: &mut Context<Self>) {
        self.renaming = None;
        self.removing = Some(id);
        cx.notify();
    }

    fn keep(&mut self, cx: &mut Context<Self>) {
        self.removing = None;
        cx.notify();
    }

    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else { return };
        self.removing = None;
        self._work = cx.spawn(async move |this, cx| {
            let deleted = cx
                .background_executor()
                .spawn(async move { artifacts::delete(&dir, &id) })
                .await;
            let _ = this.update(cx, |this, cx| match deleted {
                Ok(()) => {
                    this.notice = None;
                    artifacts::changed(cx);
                }
                Err(error) => this.failed("artifacts.error.delete_prefix", error, cx),
            });
        });
        cx.notify();
    }

    /// Save version `number` (`None`: the latest) of `meta` as a standalone
    /// page where the user picks.
    fn export(&mut self, meta: &Meta, number: Option<u32>, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else { return };
        let Some(number) = number.or_else(|| meta.latest().map(|v| v.number)) else {
            return;
        };
        let id = meta.id.clone();
        let start = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let picked = cx.prompt_for_new_path(&start, Some(&export_name(&meta.name)));
        self._work = cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(error)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.failed("artifacts.error.ask_prefix", error.to_string(), cx)
                    });
                    return;
                }
                // Cancelled.
                _ => return,
            };
            let target = path.clone();
            let written = cx
                .background_executor()
                .spawn(async move {
                    let spec = artifacts::version(&dir, &id, number)?;
                    let page = standalone_page(&id, &spec)?;
                    std::fs::write(&target, page)
                        .map_err(|error| format!("{}: {error}", target.display()))
                })
                .await;
            let _ = this.update(cx, |this, cx| match written {
                Ok(()) => {
                    this.notice = Some(Ok(format!(
                        "{} {}",
                        language::text(cx, "artifacts.export.saved_prefix"),
                        path.display()
                    )));
                    cx.notify();
                }
                Err(error) => this.failed("artifacts.error.export_prefix", error, cx),
            });
        });
    }

    /// Ask an agent to keep working on artifact `id`, from its latest version.
    fn send(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else { return };
        self._work = cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn({
                    let dir = dir.clone();
                    async move { artifacts::read(&dir, &id) }
                })
                .await;
            let _ = this.update(cx, |this, cx| match read {
                Ok(meta) => match meta.latest() {
                    Some(latest) => match artifacts::version_path(&dir, &meta.id, latest.number) {
                        Ok(path) => cx.emit(ArtifactsEvent::Run(send_prompt(&meta.name, &path))),
                        Err(why) => this.failed("artifacts.error.open_prefix", why, cx),
                    },
                    None => this.failed(
                        "artifacts.error.open_prefix",
                        format!("{} has no versions", meta.id),
                        cx,
                    ),
                },
                Err(error) => this.failed("artifacts.error.open_prefix", error, cx),
            });
        });
    }
}

/// The prompt that sends artifact `name`, whose latest spec is at `path`,
/// to an agent.
fn send_prompt(name: &str, path: &Path) -> String {
    let name_json = serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""));
    SEND_PROMPT
        .replace("{path}", &path.display().to_string())
        .replace("{name_json}", &name_json)
        .replace("{name}", name)
}

/// The suggested file name for an exported artifact: its name, without what
/// a file name can't hold, and `.html`.
fn export_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    let stem = if cleaned.is_empty() {
        "artifact"
    } else {
        cleaned
    };
    format!("{stem}.html")
}

/// An html spec as a page that runs on its own: `window.storage` falls back
/// to the browser's `localStorage` there, under keys of artifact `id`'s own
/// (`artifact:<id>:`), so two exported artifacts never share their data.
fn standalone_page(id: &str, spec: &Value) -> Result<String, String> {
    let page = HtmlSpec::parse(spec)
        .map(|spec| spec.document(EXPORT_CSS))
        .map_err(|errors| errors.join("; "))?;
    let namespace = serde_json::to_string(&format!("artifact:{id}:"))
        .map_err(|error| error.to_string())?
        .replace("</", "<\\/");
    let script = format!("<script>window.__artifactNamespace={namespace}</script>");
    Ok(page.replacen(STORAGE_SHIM, &format!("{script}{STORAGE_SHIM}"), 1))
}

/// The version numbers to pick from, the newest first.
fn versions_newest_first(meta: &Meta) -> Vec<u32> {
    let mut numbers: Vec<u32> = meta.versions.iter().map(|v| v.number).collect();
    numbers.sort_unstable_by(|a, b| b.cmp(a));
    numbers.dedup();
    numbers
}

/// The version next to `number`: the one just older (`newer == false`) or
/// just newer, if there is one.
fn step(meta: &Meta, number: u32, newer: bool) -> Option<u32> {
    let numbers = versions_newest_first(meta);
    if newer {
        numbers.into_iter().rev().find(|n| *n > number)
    } else {
        numbers.into_iter().find(|n| *n < number)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gentle_core::genui::artifact::{Meta, Version};
    use serde_json::json;

    use super::{export_name, send_prompt, standalone_page, step, versions_newest_first};
    use crate::features::genui::artifacts;

    fn meta(numbers: &[u32]) -> Meta {
        let mut meta = Meta::new("tracker-1", "Tracker", 1);
        meta.versions = numbers
            .iter()
            .map(|&number| Version {
                number,
                saved: u64::from(number),
                hash: format!("h{number}"),
            })
            .collect();
        meta
    }

    #[test]
    fn versions_are_listed_newest_first() {
        assert_eq!(versions_newest_first(&meta(&[1, 3, 2])), vec![3, 2, 1]);
        assert!(versions_newest_first(&meta(&[])).is_empty());
    }

    #[test]
    fn stepping_goes_to_the_neighbouring_version() {
        let meta = meta(&[1, 2, 4]);
        assert_eq!(step(&meta, 4, false), Some(2));
        assert_eq!(step(&meta, 2, false), Some(1));
        assert_eq!(step(&meta, 1, false), None);
        assert_eq!(step(&meta, 2, true), Some(4));
        assert_eq!(step(&meta, 4, true), None);
    }

    #[test]
    fn the_export_name_is_the_artifact_name_as_a_file() {
        assert_eq!(export_name("Habit tracker"), "Habit tracker.html");
        assert_eq!(
            export_name("a/b\\c:d*e?\"f\"<g>|"),
            "a-b-c-d-e--f--g--.html"
        );
        assert_eq!(export_name("  ..  "), "artifact.html");
        assert_eq!(export_name(""), "artifact.html");
    }

    #[test]
    fn the_exported_page_carries_storage_and_the_page() {
        let page = standalone_page("tracker-1", &json!({"html": "<p>hi</p>"})).unwrap();
        assert!(page.contains("<p>hi</p>"));
        assert!(page.contains("window.storage"));
        assert!(page.contains("color-scheme:light dark"));
        assert!(standalone_page("tracker-1", &json!({"html": ""})).is_err());
    }

    /// Two exported artifacts keep their `localStorage` data apart, and the
    /// namespace is set before the storage shim reads it.
    #[test]
    fn each_exported_page_keeps_its_data_under_its_own_namespace() {
        let one = standalone_page("tracker-1", &json!({"html": "<p>1</p>"})).unwrap();
        let two = standalone_page("budget-2", &json!({"html": "<p>2</p>"})).unwrap();
        let set_one = r#"window.__artifactNamespace="artifact:tracker-1:""#;
        let set_two = r#"window.__artifactNamespace="artifact:budget-2:""#;
        assert!(one.contains(set_one) && !one.contains(set_two));
        assert!(two.contains(set_two) && !two.contains(set_one));
        assert!(
            one.find(set_one).unwrap()
                < one
                    .find("Object.defineProperty(window,\"storage\"")
                    .unwrap()
        );
    }

    #[test]
    fn the_prompt_names_the_artifact_and_its_latest_spec() {
        let path = artifacts::version_path(Path::new("data"), "tracker-1", 3).unwrap();
        assert_eq!(path, Path::new("data/artifacts/tracker-1/v3.json"));
        let prompt = send_prompt("My \"best\" tracker", &path);
        assert!(prompt.contains("the artifact named \"My \"best\" tracker\""));
        assert!(prompt.contains(&path.display().to_string()));
        assert!(prompt.contains(r#""artifact": "My \"best\" tracker""#));
        assert!(prompt.contains("gentle_ui"));
        assert!(!prompt.contains('{'));
    }
}
