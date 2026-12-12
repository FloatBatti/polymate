//! One `html` surface: a page the agent wrote, run in an isolated web view
//! that speaks MCP Apps (`gentle_core::genui::apps`), so the same page works
//! in any MCP Apps host.
//!
//! In the conversation it is a compact card; the live page only runs in the
//! expanded view. A native web view is drawn above everything GPUI draws and
//! isn't clipped by it, so one inside a scrolling list would cover the
//! composer, menus and dialogs and stick out of the list's edges; the
//! expanded view has a fixed place, hides the page whenever something is
//! drawn over it (see [`HtmlView::set_obscured`]) and keeps one web process
//! per conversation at most.
//!
//! The page is served from the app's own scheme inside a relay document
//! (`html-host.html`) as a sandboxed iframe: opaque origin, scripts only,
//! the policy from its spec (no network by default). What it asks goes
//! through the bridge: `ui/message` and `ui/update-model-context` become
//! `/gentle-ui:event` commands, `ui/open-link` asks the user first and
//! opens the in-app browser, `ui/notifications/size-changed` sizes the page.

use crate::shared::button::ActionButton;
use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gentle_core::genui::apps::{self, Ask, Bridge};
use gentle_core::genui::artifact::{Data, Meta, StorageOp};
use gentle_core::genui::html::{self as spec, HtmlSpec};
use gentle_core::genui::{self, Outcome, Snapshot};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};

use super::diagram::{DiagramEvent, SendState};
use crate::features::browser::{Sandbox, SandboxPage, WebSurface, sandbox_url};
use crate::shared::{language, ui};

/// The relay document the page runs in.
const HOST_PAGE: &str = include_str!("html-host.html");
/// Model context is sent once the page stops changing it for this long.
const CONTEXT_QUIET: Duration = Duration::from_millis(800);
/// How long a closing page may take to answer `ui/resource-teardown`.
const TEARDOWN_WAIT: Duration = Duration::from_millis(500);
/// The card's height in the conversation (px at 100 %).
pub(super) const CARD_HEIGHT: f32 = 104.;

/// What the scheme serves for one surface.
#[derive(Default)]
struct Pages {
    host: String,
    host_csp: String,
    view: String,
    view_csp: String,
}

/// A `ui/message` on its way to the agent: the page's JSON-RPC request id
/// (answered once the extension took it) and the event command.
struct PageMessage {
    /// `None` once the page that asked is gone.
    id: Option<Value>,
    version: u64,
    command: String,
}

/// The send in flight (one at a time), until Gentle Shell ran its command.
enum Sending {
    Message(PageMessage),
    Context {
        version: u64,
    },
    /// The extension already answered it ([`HtmlView::outcome`]).
    Answered,
}

pub struct HtmlView {
    id: String,
    title: String,
    version: u64,
    /// The spec as the agent sent it (echoed in the events).
    spec_value: Value,
    spec: Option<HtmlSpec>,
    /// Why the latest spec can't be shown.
    error: Option<String>,
    expanded: bool,
    /// Something is drawn over the page, or its conversation isn't shown.
    obscured: bool,
    /// The page, while expanded (and while it closes).
    live: Option<Entity<WebSurface>>,
    /// Waiting for the page's answer to `ui/resource-teardown`.
    closing: bool,
    pages: Arc<Mutex<Pages>>,
    /// Loads so far, so each reload gets a fresh URL.
    loads: u64,
    ipc: async_channel::Sender<String>,
    bridge: Bridge,
    /// The last `ui/message`'s fate, for the footer.
    send: SendState,
    in_flight: Option<Sending>,
    /// A message the agent didn't get, kept for Retry (the page waits for
    /// its answer until then, or until Discard).
    unsent: Option<PageMessage>,
    /// The page's latest model context, not sent yet.
    context: Option<(Vec<Value>, Option<Value>)>,
    /// Bumped by each context update, so only the last one's timer sends.
    context_generation: u64,
    /// A link the page wants opened, waiting for the user.
    link: Option<(Value, String)>,
    /// The page's own height (`size-changed`), px.
    content_height: Option<f32>,
    /// The space the page may take, written while painting.
    area: Rc<Cell<Bounds<Pixels>>>,
    _ipc: Task<()>,
    pub(super) env: super::share::Env,
    /// The artifact this page is kept as (its folder), once saved.
    artifact: Option<String>,
    /// What the page saved through `window.storage` while it isn't kept as
    /// an artifact (an artifact's data stays on disk).
    data: Data,
    /// `window.storage` calls waiting for their turn: they are answered in
    /// the order they came, one at a time.
    storage_queue: VecDeque<(Value, StorageOp)>,
    /// A storage call runs on the artifact's data.
    storage_busy: bool,
    /// Saves as an artifact running (storage calls wait for them).
    keeping: u32,
    /// Shown by an Artifacts tab: no conversation behind the page.
    standalone: bool,
    /// The last save as an artifact: its name, or why it failed.
    kept: Option<Result<String, String>>,
    /// Why the last storage call on the artifact failed, until one works.
    storage_error: Option<String>,
}

impl EventEmitter<DiagramEvent> for HtmlView {}

impl HtmlView {
    /// A panel shown again (a reopened or reloaded conversation): its page
    /// never rewrites a version of the artifact it names.
    pub fn new(snapshot: &Snapshot, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(snapshot, None, cx);
        view.keep_named(false, cx);
        view
    }

    /// A panel the agent made during a live turn: its page is the agent's
    /// update to the artifact it names (see [`Self::keep_named`]).
    pub fn new_live(snapshot: &Snapshot, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(snapshot, None, cx);
        view.keep_named(true, cx);
        view
    }

    /// Version `number` of an artifact, for an Artifacts tab: the page
    /// with the artifact's data, and no conversation to send to. It never
    /// saves a version: the spec's `artifact` name may be an old one.
    pub fn artifact(meta: &Meta, number: u32, spec: Value, cx: &mut Context<Self>) -> Self {
        let snapshot = Self::artifact_snapshot(meta, number, spec);
        Self::build(&snapshot, Some(meta.id.clone()), cx)
    }

    /// `spec` is what the version this page shows ([`Self::artifact`]) holds
    /// now: when the agent wrote it again, its new data reaches the running
    /// page as in a panel ([`Self::set_snapshot`]).
    pub fn refresh_artifact(
        &mut self,
        meta: &Meta,
        number: u32,
        spec: Value,
        cx: &mut Context<Self>,
    ) {
        if spec != self.spec_value {
            self.set_snapshot(&Self::artifact_snapshot(meta, number, spec), true, cx);
        }
    }

    fn artifact_snapshot(meta: &Meta, number: u32, spec: Value) -> Snapshot {
        Snapshot {
            id: format!("artifact-{}", meta.id),
            version: u64::from(number),
            kind: "html".into(),
            title: meta.name.clone(),
            spec,
            closed: false,
        }
    }

    /// The view, kept as nothing yet; `standalone` (an Artifacts tab)
    /// shows that artifact's page.
    fn build(snapshot: &Snapshot, standalone: Option<String>, cx: &mut Context<Self>) -> Self {
        let (ipc, inbox) = async_channel::unbounded::<String>();
        let receiver = cx.spawn(async move |this, cx| {
            while let Ok(message) = inbox.recv().await {
                if this
                    .update(cx, |view, cx| view.receive(&message, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut view = Self {
            id: snapshot.id.clone(),
            title: snapshot.title.clone(),
            version: snapshot.version,
            spec_value: Value::Null,
            spec: None,
            error: None,
            expanded: false,
            obscured: false,
            live: None,
            closing: false,
            pages: Arc::default(),
            loads: 0,
            ipc,
            bridge: Bridge::new(
                "polymate",
                env!("CARGO_PKG_VERSION"),
                apps::capabilities(json!({})),
                json!({}),
            ),
            send: SendState::Idle,
            in_flight: None,
            unsent: None,
            context: None,
            context_generation: 0,
            link: None,
            content_height: None,
            area: Rc::default(),
            _ipc: receiver,
            env: Default::default(),
            standalone: standalone.is_some(),
            artifact: standalone,
            data: Data::default(),
            storage_queue: VecDeque::new(),
            storage_busy: false,
            keeping: 0,
            kept: None,
            storage_error: None,
        };
        view.read_spec(&snapshot.spec);
        view
    }

    /// A page the agent named (`artifact` in its spec) is kept as that
    /// artifact: a new version when the page is new to it. A page kept
    /// already moves to the artifact a newer spec names, without its data.
    /// `live`: the agent updated the page on screen or showed it in a new
    /// panel during a live turn (new data for the same page refreshes the
    /// latest version); otherwise the page is shown again and never
    /// rewrites a version.
    fn keep_named(&mut self, live: bool, cx: &mut Context<Self>) {
        if self.standalone {
            return;
        }
        let Some(name) = self.spec.as_ref().and_then(|spec| spec.artifact.clone()) else {
            return;
        };
        self.keep(name, false, live, cx);
    }

    /// "Save as artifact": a new artifact under the page's title (made
    /// free), with what the page saved. Ignored while a save runs.
    fn save_as_artifact(&mut self, cx: &mut Context<Self>) {
        if self.spec.is_some() && self.artifact.is_none() && self.keeping == 0 {
            self.keep(self.display_title().to_string(), true, false, cx);
        }
    }

    /// Save the page as artifact `name` (`new`: always a new artifact;
    /// `live`: see [`Self::keep_named`]). What the page saved while it
    /// wasn't kept goes along; storage calls wait until it's done.
    fn keep(&mut self, name: String, new: bool, live: bool, cx: &mut Context<Self>) {
        let Some(dir) = super::store::dir(cx) else {
            return;
        };
        let spec = self.spec_value.clone();
        let data = if self.artifact.is_none() {
            self.data.clone()
        } else {
            Data::default()
        };
        let bound = self.artifact.clone();
        let was_bound = bound.clone();
        self.keeping += 1;
        cx.spawn(async move |this, cx| {
            let (saved, gone) = cx
                .background_executor()
                .spawn(async move {
                    let saved = if new {
                        super::artifacts::create(&dir, &name, &spec, &data).map(Some)
                    } else {
                        super::artifacts::save(&dir, &name, &spec, &data, live)
                    };
                    let gone = matches!(saved, Ok(None))
                        && bound
                            .as_deref()
                            .is_some_and(|id| !super::artifacts::exists(&dir, id));
                    (saved, gone)
                })
                .await;
            let kept = matches!(saved, Ok(Some(_)));
            let _ = this.update(cx, |view, cx| {
                view.keeping -= 1;
                match saved {
                    Ok(Some(saved)) => {
                        view.kept = Some(Ok(saved.meta.name.clone()));
                        view.adopt(saved.meta.id);
                    }
                    // The page was a deleted artifact's: a view still bound
                    // to it keeps what the page saves in memory from now on.
                    Ok(None) => {
                        if gone && view.artifact == was_bound {
                            view.artifact = None;
                            view.data = Data::default();
                        }
                    }
                    Err(why) => view.kept = Some(Err(why)),
                }
                view.pump_storage(cx);
                cx.notify();
            });
            // The page is kept whatever became of this panel meanwhile.
            if kept {
                cx.update(super::artifacts::changed);
            }
        })
        .detach();
    }

    /// The page is kept as artifact `id` from now on: what it saved went
    /// with the save, and the artifact's own data is used.
    fn adopt(&mut self, id: String) {
        if self.artifact.as_deref() != Some(id.as_str()) {
            self.artifact = Some(id);
            self.data = Data::default();
        }
    }

    /// A `window.storage` call: answered in turn ([`Self::pump_storage`]).
    fn storage(&mut self, id: Value, op: StorageOp, cx: &mut Context<Self>) {
        self.storage_queue.push_back((id, op));
        self.pump_storage(cx);
    }

    /// Answer the storage calls waiting, in the order they came: from this
    /// view's own data while the page isn't kept, else on the artifact's
    /// data on disk, one at a time, each answered once it is written. None
    /// runs while the page is being saved (its data may go along).
    fn pump_storage(&mut self, cx: &mut Context<Self>) {
        if self.storage_busy || self.keeping > 0 {
            return;
        }
        let Some(artifact) = self.artifact.clone() else {
            while let Some((id, op)) = self.storage_queue.pop_front() {
                match self.data.apply(&op) {
                    Ok((answer, _)) => {
                        self.post(&apps::reply(&id, answer), cx);
                        self.storage_worked(cx);
                    }
                    Err(why) => self.post(&apps::error(&id, apps::DENIED, &why), cx),
                }
            }
            return;
        };
        let Some((id, op)) = self.storage_queue.pop_front() else {
            return;
        };
        let dir = super::store::dir(cx);
        self.storage_busy = true;
        cx.spawn(async move |this, cx| {
            let (result, gone, op) = match dir {
                Some(dir) => {
                    let bound = artifact.clone();
                    cx.background_executor()
                        .spawn(async move {
                            let result = super::artifacts::apply(&dir, &bound, &op);
                            let gone = result.is_err() && !super::artifacts::exists(&dir, &bound);
                            (result, gone, op)
                        })
                        .await
                }
                None => (Err("there's no data folder".to_string()), false, op),
            };
            let _ = this.update(cx, |view, cx| {
                view.storage_busy = false;
                match result {
                    Ok(answer) => {
                        view.post(&apps::reply(&id, answer), cx);
                        view.storage_worked(cx);
                    }
                    // The artifact was deleted under an open conversation
                    // panel: the page goes on with storage of its own.
                    Err(_)
                        if gone
                            && !view.standalone
                            && view.artifact.as_deref() == Some(artifact.as_str()) =>
                    {
                        view.artifact = None;
                        view.data = Data::default();
                        view.storage_queue.push_front((id, op));
                        cx.notify();
                    }
                    Err(why) => view.storage_failed(&id, &why, cx),
                }
                view.pump_storage(cx);
            });
        })
        .detach();
    }

    /// The page hears its storage call failed, and so does the user: in
    /// the Artifacts tab's notice, or the header's chip.
    fn storage_failed(&mut self, id: &Value, why: &str, cx: &mut Context<Self>) {
        self.post(&apps::error(id, apps::DENIED, why), cx);
        if self.standalone {
            let prefix = language::text(cx, "artifacts.error.storage_prefix");
            cx.emit(DiagramEvent::Notice(Err(format!("{prefix} {why}"))));
        } else {
            self.storage_error = Some(why.to_string());
            cx.notify();
        }
    }

    /// A storage call worked: an earlier one's failure is no longer shown.
    fn storage_worked(&mut self, cx: &mut Context<Self>) {
        if self.storage_error.take().is_some() {
            cx.notify();
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The page as the agent sent it, for the Export menu.
    fn source(&self) -> super::share::Source {
        super::share::Source {
            id: self.id.clone(),
            kind: "html".into(),
            title: self.display_title().to_string(),
            spec: self.spec_value.clone(),
            root: self.env.root.clone(),
        }
    }

    fn read_spec(&mut self, value: &Value) {
        self.spec_value = value.clone();
        match HtmlSpec::parse(value) {
            Ok(spec) => {
                self.error = None;
                self.spec = Some(spec);
            }
            Err(errors) => self.error = Some(errors.join("\n")),
        }
    }

    /// A newer version from the transcript: a new page or policy reloads it,
    /// new data reaches the running page as a tool result.
    pub fn set_snapshot(&mut self, snapshot: &Snapshot, replaced: bool, cx: &mut Context<Self>) {
        let same = snapshot.version == self.version && snapshot.title == self.title;
        if !replaced && (same || snapshot.version < self.version) {
            return;
        }
        if same && snapshot.spec == self.spec_value {
            return;
        }
        let before = self.spec.clone();
        // A newer version with another spec while the conversation runs:
        // the agent's update. A page message bumps the version and keeps
        // the spec, so it updates nothing.
        let live = !replaced && snapshot.version > self.version && snapshot.spec != self.spec_value;
        self.version = snapshot.version;
        self.title = snapshot.title.clone();
        self.read_spec(&snapshot.spec);
        self.keep_named(live, cx);
        let same_page = matches!((&before, &self.spec), (Some(old), Some(new)) if old.html == new.html && old.csp == new.csp);
        let new_data = before.as_ref().map(|s| &s.data) != self.spec.as_ref().map(|s| &s.data);
        if same_page {
            if new_data {
                self.deliver_result(cx);
            }
        } else if self.live.is_some() && !self.closing {
            self.content_height = None;
            self.load(cx);
        }
        cx.notify();
    }

    pub fn set_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.expanded == expanded {
            return;
        }
        self.expanded = expanded;
        if expanded {
            if self.closing {
                self.drop_live();
            }
            self.load(cx);
        } else {
            self.close(cx);
        }
        cx.notify();
    }

    /// Hide the page while something is drawn over it or its conversation
    /// isn't on screen.
    pub fn set_obscured(&mut self, obscured: bool, cx: &mut Context<Self>) {
        if self.obscured != obscured {
            self.obscured = obscured;
            self.sync_cover(cx);
        }
    }

    /// Whether Gentle Shell ran the last [`DiagramEvent::Send`]'s command.
    /// The extension answers first ([`Self::outcome`]); an answer only here
    /// means an extension that doesn't send outcomes.
    pub fn sent(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if let Some(sending) = self.in_flight.take() {
            self.settle(sending, result, cx);
        }
        // The next send waits for this one's command to finish.
        if self.context.is_some() {
            self.send_context(cx);
        }
        cx.notify();
    }

    /// The extension's answer to the event in flight: the page hears
    /// whether its message reached the agent, the footer says so.
    pub fn outcome(&mut self, outcome: &Outcome, cx: &mut Context<Self>) {
        let version = match &self.in_flight {
            Some(Sending::Message(PageMessage { version, .. }) | Sending::Context { version }) => {
                *version
            }
            _ => return,
        };
        if version != outcome.version {
            return;
        }
        if let Some(sending) = self.in_flight.replace(Sending::Answered) {
            let result = outcome.result.as_ref().map(|_| ()).map_err(String::clone);
            self.settle(sending, result, cx);
        }
        if let Ok(current) = &outcome.result {
            // A message is a new version of the page's surface (same spec).
            self.version = self.version.max(*current);
        }
        cx.notify();
    }

    fn settle(&mut self, sending: Sending, result: Result<(), String>, cx: &mut Context<Self>) {
        match sending {
            Sending::Message(message) => match result {
                Ok(()) => {
                    if let Some(id) = &message.id {
                        self.post(&apps::reply(id, json!({})), cx);
                    }
                    self.send = SendState::Sent;
                }
                // The page keeps waiting: Retry sends it again, Discard
                // tells the page it didn't go.
                Err(error) => {
                    self.unsent = Some(message);
                    self.send = SendState::Failed(error);
                }
            },
            Sending::Context { .. } => {
                if let Err(error) = result {
                    self.send = SendState::Failed(error);
                }
            }
            Sending::Answered => {}
        }
    }

    /// Send the message the agent didn't get again.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if self.in_flight.is_some() {
            return;
        }
        let Some(message) = self.unsent.take() else {
            return;
        };
        let command = message.command.clone();
        self.send = SendState::Sending {
            version: message.version,
            spec: (),
        };
        self.in_flight = Some(Sending::Message(message));
        cx.emit(DiagramEvent::Send(command));
        cx.notify();
    }

    /// Give up on the message the agent didn't get: the page hears so.
    fn discard(&mut self, cx: &mut Context<Self>) {
        let Some(message) = self.unsent.take() else {
            return;
        };
        let error = match &self.send {
            SendState::Failed(error) => error.clone(),
            _ => "Not sent".to_string(),
        };
        if let Some(id) = &message.id {
            self.post(&apps::error(id, apps::DENIED, &error), cx);
        }
        self.send = SendState::Idle;
        cx.notify();
    }

    // ── The page ──────────────────────────────────────────────────────────

    /// (Re)load the page: serve the current spec and point a sandboxed web
    /// view at it (a new one when none runs).
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(spec) = self.spec.clone() else {
            return;
        };
        self.loads += 1;
        let view_url = sandbox_url(&format!("view?v={}", self.loads));
        let host_url = sandbox_url(&format!("host?v={}", self.loads));
        let origin = sandbox_url("");
        {
            let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
            pages.host = HOST_PAGE
                .replace("{{BACKGROUND}}", &css(ui::well()))
                .replace("{{VIEW}}", &view_url);
            pages.host_csp = format!(
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
                 frame-src {}; base-uri 'none'; form-action 'none'",
                origin.trim_end_matches('/')
            );
            pages.view = spec.document(&base_css(cx));
            pages.view_csp = spec.csp.policy();
        }
        self.forget_page();
        self.bridge
            .set_capabilities(apps::capabilities(spec.csp.to_value()));
        self.link = None;
        match &self.live {
            Some(live) => live.update(cx, |surface, cx| surface.navigate(host_url, cx)),
            None => {
                let pages = self.pages.clone();
                let csp = spec.csp.clone();
                let sandbox = Sandbox {
                    serve: Arc::new(move |path| {
                        let pages = pages.lock().unwrap_or_else(|e| e.into_inner());
                        match path {
                            "host" => Some(SandboxPage {
                                html: pages.host.clone(),
                                csp: pages.host_csp.clone(),
                            }),
                            "view" => Some(SandboxPage {
                                html: pages.view.clone(),
                                csp: pages.view_csp.clone(),
                            }),
                            _ => None,
                        }
                    }),
                    ipc: self.ipc.clone(),
                    frames: Rc::new(move |url| csp.allows_frame(url)),
                };
                self.live = Some(cx.new(|_| WebSurface::sandboxed(host_url, sandbox)));
            }
        }
        self.sync_cover(cx);
    }

    /// Collapse: warn the page (`ui/resource-teardown`) and drop it once it
    /// answers, or after [`TEARDOWN_WAIT`].
    fn close(&mut self, cx: &mut Context<Self>) {
        if let Some((id, _)) = self.link.take() {
            self.post(&apps::error(&id, apps::DENIED, "The page was closed"), cx);
        }
        let Some(request) = self
            .live
            .as_ref()
            .and_then(|_| self.bridge.teardown("closed"))
        else {
            self.drop_live();
            return;
        };
        self.post(&request, cx);
        self.closing = true;
        self.sync_cover(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TEARDOWN_WAIT).await;
            let _ = this.update(cx, |view, cx| {
                if view.closing {
                    view.drop_live();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn drop_live(&mut self) {
        self.live = None;
        self.closing = false;
        self.link = None;
        self.forget_page();
    }

    /// The page instance is gone (closed or reloaded): its requests can't
    /// be answered any more, and a message it wasn't told about is dropped.
    fn forget_page(&mut self) {
        self.bridge.reset();
        self.unsent = None;
        if let Some(Sending::Message(message)) = &mut self.in_flight {
            message.id = None;
        }
    }

    /// Show the native view only when nothing may be drawn over it.
    fn sync_cover(&self, cx: &mut Context<Self>) {
        let covered = !self.expanded || self.obscured || self.closing || self.link.is_some();
        if let Some(live) = &self.live {
            live.update(cx, |surface, cx| surface.set_covered(covered, cx));
        }
    }

    /// The live page: which web view runs it, whether it is hidden, and how
    /// many times it was loaded.
    #[cfg(test)]
    pub(crate) fn page_state(&self, cx: &App) -> Option<(EntityId, bool, u64)> {
        let live = self.live.as_ref()?;
        Some((live.entity_id(), live.read(cx).is_covered(), self.loads))
    }

    /// The data the page is given.
    #[cfg(test)]
    pub(crate) fn page_data(&self) -> Option<&Value> {
        self.spec.as_ref().map(|spec| &spec.data)
    }

    /// Post a JSON-RPC message to the page (through the relay document).
    fn post(&self, message: &Value, cx: &App) {
        if let Some(live) = &self.live {
            live.read(cx)
                .evaluate(&format!("window.__gentleDeliver({message})"));
        }
    }

    /// The page's data as a tool result (after the handshake only: the
    /// handshake sends it anyway).
    fn deliver_result(&mut self, cx: &mut Context<Self>) {
        let Some(spec) = &self.spec else { return };
        if !self.bridge.ready() {
            return;
        }
        let result = apps::tool_result(&self.result_text(), &spec.data);
        if let Some(message) = self.bridge.notify("ui/notifications/tool-result", result) {
            self.post(&message, cx);
        }
    }

    fn result_text(&self) -> String {
        format!(
            "HTML UI \"{}\" ({}, v{}) shown by the agent's gentle_ui tool.",
            self.display_title(),
            self.id,
            self.version
        )
    }

    /// One message the page posted.
    fn receive(&mut self, raw: &str, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        // Esc pressed inside the page: the web view kept the keyboard.
        if spec::is_escape(raw) {
            if self.expanded {
                cx.emit(DiagramEvent::Collapse);
            }
            return;
        }
        let step = self.bridge.receive(raw);
        for message in &step.post {
            self.post(message, cx);
        }
        match step.ask {
            Some(Ask::Ready) => {
                let data = self
                    .spec
                    .as_ref()
                    .map(|s| s.data.clone())
                    .unwrap_or_default();
                if let Some(message) = self
                    .bridge
                    .notify("ui/notifications/tool-input", apps::tool_input(&data))
                {
                    self.post(&message, cx);
                }
                self.deliver_result(cx);
            }
            Some(Ask::Storage { id, op }) => self.storage(id, op, cx),
            Some(Ask::Message { id, .. }) if self.standalone => {
                let why = language::text(cx, "genui.artifact.no_agent");
                self.post(&apps::error(&id, apps::DENIED, &why), cx);
            }
            Some(Ask::Context { id, .. }) if self.standalone => {
                self.post(&apps::reply(&id, json!({})), cx);
            }
            Some(Ask::Message { id, text }) => {
                if self.in_flight.is_some() || self.unsent.is_some() {
                    let busy = "Another message to the agent is still being sent";
                    self.post(&apps::error(&id, apps::DENIED, busy), cx);
                    return;
                }
                let shown: String = text.chars().take(200).collect();
                let more = if shown.len() < text.len() { "…" } else { "" };
                let command = genui::event_command_json(
                    &self.id,
                    self.version,
                    &[json!({ "op": "message", "text": text })],
                    &[format!("said: “{shown}{more}”")],
                    &self.spec_value,
                    None,
                );
                self.send = SendState::Sending {
                    version: self.version,
                    spec: (),
                };
                self.in_flight = Some(Sending::Message(PageMessage {
                    id: Some(id),
                    version: self.version,
                    command: command.clone(),
                }));
                cx.emit(DiagramEvent::Send(command));
                cx.notify();
            }
            Some(Ask::Context {
                id,
                content,
                structured,
            }) => {
                // Stored by the host (this view) now; the agent gets the
                // latest one when it stops changing.
                self.post(&apps::reply(&id, json!({})), cx);
                self.context = Some((content, structured));
                self.context_generation += 1;
                let generation = self.context_generation;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CONTEXT_QUIET).await;
                    let _ = this.update(cx, |view, cx| {
                        if view.context_generation == generation {
                            view.send_context(cx);
                        }
                    });
                })
                .detach();
            }
            Some(Ask::OpenLink { id, url }) => {
                if self.link.is_some() {
                    let busy = "Another link is waiting for the user";
                    self.post(&apps::error(&id, apps::DENIED, busy), cx);
                    return;
                }
                self.link = Some((id, url));
                self.sync_cover(cx);
                cx.notify();
            }
            Some(Ask::Resize { height, .. }) => {
                let height = height.map(|h| h.clamp(spec::MIN_HEIGHT, spec::MAX_HEIGHT) as f32);
                if height.is_some() && height != self.content_height {
                    self.content_height = height;
                    cx.notify();
                }
            }
            Some(Ask::Close) => cx.emit(DiagramEvent::Collapse),
            Some(Ask::TornDown) => {
                if self.closing {
                    self.drop_live();
                    cx.notify();
                }
            }
            Some(Ask::Log { .. }) | None => {}
        }
    }

    /// Send the page's latest model context (unless a send is in flight:
    /// [`Self::sent`] sends it next).
    fn send_context(&mut self, cx: &mut Context<Self>) {
        if self.in_flight.is_some() {
            return;
        }
        let Some((content, structured)) = self.context.take() else {
            return;
        };
        let mut change = json!({ "op": "context", "content": content });
        if let Some(structured) = structured {
            change["structuredContent"] = structured;
        }
        let command = genui::event_command_json(
            &self.id,
            self.version,
            &[change],
            &["updated what the agent should know".to_string()],
            &self.spec_value,
            None,
        );
        self.in_flight = Some(Sending::Context {
            version: self.version,
        });
        cx.emit(DiagramEvent::Send(command));
    }

    /// The user answered the page's link request.
    fn answer_link(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some((id, url)) = self.link.take() else {
            return;
        };
        if open {
            self.post(&apps::reply(&id, json!({})), cx);
            cx.emit(DiagramEvent::OpenWeb(url));
        } else {
            let denied = "Link opening denied by user";
            self.post(&apps::error(&id, apps::DENIED, denied), cx);
        }
        self.sync_cover(cx);
        cx.notify();
    }

    /// The host context for the page in `area`, sent when it changed.
    fn sync_context(&mut self, window: &Window, cx: &mut Context<Self>) {
        let area = self.area.get();
        if self.live.is_none() || area.size.width <= px(1.) {
            return;
        }
        let colors = [
            ui::well(),
            ui::raised(),
            ui::panel(),
            ui::fg(),
            ui::muted(),
            ui::faint(),
            ui::border(),
            ui::border_strong(),
            ui::accent(),
            ui::info(),
            ui::success(),
            ui::danger(),
            ui::warning(),
        ]
        .map(css);
        let [
            background,
            raised,
            well,
            fg,
            muted,
            faint,
            border,
            border_strong,
            accent,
            info,
            success,
            danger,
            warning,
        ] = &colors;
        let font_sans = format!("\"{}\", system-ui, sans-serif", cx.theme().font_family);
        let font_mono = format!("\"{}\", ui-monospace, monospace", ui::mono());
        let palette = apps::Palette {
            dark: cx.theme().is_dark(),
            background,
            raised,
            well,
            fg,
            muted,
            faint,
            border,
            border_strong,
            accent,
            info,
            success,
            danger,
            warning,
            font_sans: &font_sans,
            font_mono: &font_mono,
            rem: f64::from(f32::from(window.rem_size())),
        };
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|v| !v.is_empty()))
            .and_then(|posix| apps::locale_tag(&posix));
        let context = apps::host_context(
            &palette,
            f64::from(f32::from(area.size.width)),
            f64::from(f32::from(area.size.height)),
            locale.as_deref(),
            concat!("polymate/", env!("CARGO_PKG_VERSION")),
        );
        if let Some(message) = self.bridge.set_context(context) {
            self.post(&message, cx);
        }
    }

    pub(super) fn display_title(&self) -> &str {
        if self.title.is_empty() {
            "HTML"
        } else {
            &self.title
        }
    }

    /// "12 KiB · isolated" or the origins the page may reach.
    fn reach(&self, cx: &App) -> (IconName, Hsla, String) {
        let Some(spec) = &self.spec else {
            return (
                IconName::CircleAlert,
                ui::danger(),
                language::text(cx, "genui.html.unshowable"),
            );
        };
        let mut origins: Vec<&str> = spec
            .csp
            .connect
            .iter()
            .chain(&spec.csp.resources)
            .chain(&spec.csp.frames)
            .map(|o| o.split_once("://").map_or(o.as_str(), |(_, rest)| rest))
            .collect();
        origins.sort_unstable();
        origins.dedup();
        if origins.is_empty() {
            (
                IconName::ShieldCheck,
                ui::success(),
                language::text(cx, "genui.html.isolated"),
            )
        } else {
            (
                IconName::Globe,
                ui::warning(),
                format!(
                    "{} {}",
                    language::text(cx, "genui.html.may_reach"),
                    origins.join(", ")
                ),
            )
        }
    }
}

/// A color as CSS.
fn css(color: Hsla) -> String {
    let c = Rgba::from(color);
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    if c.a >= 0.999 {
        format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
    } else {
        format!(
            "rgba({}, {}, {}, {:.3})",
            byte(c.r),
            byte(c.g),
            byte(c.b),
            c.a
        )
    }
}

/// The host's defaults under the page's own styles: the app's text color,
/// font and color scheme on a transparent background (the relay document
/// paints the card's body color).
fn base_css(cx: &App) -> String {
    format!(
        ":root{{color-scheme:{};color:{};font-family:\"{}\",system-ui,sans-serif;background:transparent}}",
        if cx.theme().is_dark() {
            "dark"
        } else {
            "light"
        },
        css(ui::fg()),
        cx.theme().font_family
    )
}

impl Render for HtmlView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.expanded {
            self.sync_context(window, cx);
        }
        let shell = v_flex()
            .size_full()
            .rounded_xl()
            .bg(ui::surface())
            .border_1()
            .border_color(ui::border())
            .overflow_hidden();
        if !self.expanded {
            return shell.child(self.render_card(cx)).into_any_element();
        }
        if self.standalone {
            return shell.child(self.render_page(cx)).into_any_element();
        }
        shell
            .child(self.render_header(cx))
            .child(self.render_page(cx))
            .child(self.render_footer(cx))
            .into_any_element()
    }
}

impl HtmlView {
    fn title_row(&self, cx: &App) -> Div {
        let (icon, color, reach) = self.reach(cx);
        h_flex()
            .gap_2()
            .min_w_0()
            .child(Icon::new(IconName::CodeXml).small().text_color(ui::info()))
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .truncate()
                    .text_size(rems(13. / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::champagne())
                    .child(self.display_title().to_string()),
            )
            .child(ui::chip(format!("v{}", self.version), ui::info()).flex_shrink_0())
            .child(
                h_flex()
                    .min_w_0()
                    .flex_shrink(1.)
                    .gap_1()
                    .text_size(rems(12. / 16.))
                    .text_color(ui::muted())
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(div().min_w_0().truncate().child(reach)),
            )
    }

    /// The card in the conversation: what the page is and a way in.
    fn render_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let note = match (&self.error, &self.send) {
            (Some(error), _) => (
                ui::danger(),
                error.lines().next().unwrap_or_default().to_string(),
            ),
            (None, SendState::Sent) => (
                ui::success(),
                language::text(cx, "genui.html.message_reached"),
            ),
            (None, SendState::Failed(error)) => (ui::danger(), error.clone()),
            _ => (ui::faint(), language::text(cx, "genui.html.card_note")),
        };
        v_flex()
            .id("genui-html-card")
            .size_full()
            .px_3()
            .py_2()
            .gap_1p5()
            .justify_center()
            .cursor_pointer()
            .hover(|d| d.bg(ui::surface_hover()))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.spec.is_some() {
                    cx.emit(DiagramEvent::Expand);
                }
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(self.title_row(cx).flex_1())
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(super::share::tools(&self.env, "html", Self::source, cx)),
                    )
                    .when(self.spec.is_some(), |row| {
                        row.child(
                            ActionButton::new("genui-html-open")
                                .primary()
                                .xsmall()
                                .icon(Icon::new(IconName::Maximize2))
                                .label(language::text(cx, "genui.html.open"))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.emit(DiagramEvent::Expand);
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(12. / 16.))
                    .text_color(note.0)
                    .child(note.1),
            )
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .px_3()
            .py_1p5()
            .gap_2()
            .min_w_0()
            .child(self.title_row(cx).flex_1())
            .child(self.render_kept(cx))
            .child(super::share::tools(&self.env, "html", Self::source, cx))
            .child(
                ActionButton::new("genui-html-collapse")
                    .ghost()
                    .xsmall()
                    .text_color(ui::muted())
                    .icon(Icon::new(IconName::Minimize2))
                    .tooltip(language::text(cx, "genui.panel.back_to_conversation"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DiagramEvent::Collapse))),
            )
    }

    /// The page at its preferred height (what it reports, else the spec's,
    /// else all the room), or the link question in its place.
    fn render_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let area = self.area.clone();
        let height = self
            .content_height
            .or(self.spec.as_ref().and_then(|s| s.height.map(|h| h as f32)));
        let page = div()
            .w_full()
            .rounded_lg()
            .bg(ui::well())
            .overflow_hidden()
            .map(|d| match height {
                Some(h) => d.h(px(h)).max_h_full(),
                None => d.h_full(),
            });
        let page = match (&self.link, &self.error, &self.live) {
            (Some((_, url)), _, _) => page.child(self.render_link(url, cx)),
            (None, Some(error), _) => page.child(
                div()
                    .p_3()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(12.))
                    .text_color(ui::danger())
                    .whitespace_normal()
                    .child(error.clone()),
            ),
            (None, None, Some(live)) => page.child(live.clone()),
            (None, None, None) => page,
        };
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .px_2()
            .child(
                canvas(
                    move |bounds, window, _| {
                        if area.get() != bounds {
                            area.set(bounds);
                            // Lay the page out for this size on the next
                            // frame (notifying from prepaint draws it stale).
                            ui::request_animation_frame(window);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(page)
    }

    /// "Save as artifact" (not while a save runs), or the artifact the page
    /// is kept as (and why keeping it or its last storage call failed, if
    /// one did).
    fn render_kept(&self, cx: &mut Context<Self>) -> AnyElement {
        let failed = match &self.kept {
            Some(Err(why)) => Some(why),
            _ => self.storage_error.as_ref(),
        };
        if let Some(why) = failed {
            return ui::chip(
                format!("{}: {why}", language::text(cx, "genui.artifact.failed")),
                ui::danger(),
            )
            .max_w(rems(20.))
            .truncate()
            .into_any_element();
        }
        match (&self.artifact, &self.kept) {
            (Some(id), kept) => {
                let id = id.clone();
                let tip = language::text(cx, "genui.artifact.open_tab");
                let name = match kept {
                    Some(Ok(name)) => name.clone(),
                    _ => self.display_title().to_string(),
                };
                ui::chip(
                    format!("{} · {name}", language::text(cx, "genui.artifact.chip")),
                    ui::success(),
                )
                .id("genui-html-artifact")
                .debug_selector(|| "genui-html-artifact".into())
                .cursor_pointer()
                .hover(|d| d.opacity(0.8))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_click(
                    cx.listener(move |_, _, _, cx| cx.emit(DiagramEvent::OpenArtifact(id.clone()))),
                )
                .into_any_element()
            }
            (None, _) if self.spec.is_some() && self.keeping == 0 => {
                ActionButton::new("genui-html-save-artifact")
                    .ghost()
                    .xsmall()
                    .text_color(ui::muted())
                    .icon(Icon::new(IconName::Bookmark))
                    .label(language::text(cx, "genui.artifact.save"))
                    .tooltip(language::text(cx, "genui.artifact.save_why"))
                    .on_click(cx.listener(|this, _, _, cx| this.save_as_artifact(cx)))
                    .into_any_element()
            }
            (None, _) => div().into_any_element(),
        }
    }

    fn render_link(&self, url: &str, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(Icon::new(IconName::ExternalLink).text_color(ui::accent()))
            .child(
                div()
                    .text_size(rems(13. / 16.))
                    .text_color(ui::fg())
                    .child(language::text(cx, "genui.html.link_asked")),
            )
            .child(
                div()
                    .max_w_full()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(ui::raised())
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(12.))
                    .text_color(ui::muted())
                    .truncate()
                    .child(url.to_string()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        ActionButton::new("genui-html-link-cancel")
                            .secondary()
                            .small()
                            .label(language::text(cx, "genui.html.link_cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.answer_link(false, cx))),
                    )
                    .child(
                        ActionButton::new("genui-html-link-open")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Globe))
                            .label(language::text(cx, "genui.html.link_open"))
                            .on_click(cx.listener(|this, _, _, cx| this.answer_link(true, cx))),
                    ),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let footer = h_flex()
            .px_3()
            .py_1p5()
            .gap_2()
            .min_h(rems(34. / 16.))
            .text_size(rems(12. / 16.));
        match &self.send {
            SendState::Sending { .. } => footer
                .text_color(ui::muted())
                .child(ui::spinner(Size::XSmall, ui::info()))
                .child(language::text(cx, "genui.html.sending")),
            SendState::Sent => footer
                .text_color(ui::success())
                .child(Icon::new(IconName::CircleCheck).xsmall())
                .child(language::text(cx, "genui.panel.sent")),
            SendState::Failed(error) => footer
                .text_color(ui::danger())
                .child(Icon::new(IconName::CircleAlert).xsmall())
                .child(div().flex_1().min_w_0().truncate().child(error.clone()))
                .when(self.unsent.is_some(), |footer| {
                    footer
                        .child(
                            ActionButton::new("genui-html-discard")
                                .secondary()
                                .xsmall()
                                .label(language::text(cx, "genui.panel.discard"))
                                .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                        )
                        .child(
                            ActionButton::new("genui-html-retry")
                                .primary()
                                .xsmall()
                                .icon(Icon::new(IconName::RefreshCw))
                                .label(language::text(cx, "genui.panel.retry"))
                                .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                        )
                }),
            SendState::Idle => footer.text_color(ui::faint()).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(language::text(cx, "genui.html.footer")),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gentle_core::genui::artifact::{Data, StorageOp};
    use gentle_core::genui::{Outcome, Snapshot};
    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use gpui_kit::{AppContext as _, Entity, TestAppContext};
    use serde_json::{Value, json};

    use super::super::{artifacts, store::StoreDir};
    use super::{DiagramEvent, HtmlView, PageMessage, SendState, Sending};

    const COMMAND: &str = "/gentle-ui:event {\"id\":\"page\",\"version\":1}";

    /// A data folder of the test's own, used by the views.
    fn data_dir(cx: &mut TestAppContext, name: &str) -> std::path::PathBuf {
        let data = std::env::temp_dir().join(format!(
            "polymate-html-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&data).unwrap();
        cx.update(|cx| cx.set_global(StoreDir(data.clone())));
        data
    }

    fn snapshot(id: &str, title: &str, spec: Value) -> Snapshot {
        Snapshot {
            id: id.into(),
            version: 1,
            kind: "html".into(),
            title: title.into(),
            spec,
            closed: false,
        }
    }

    fn set(view: &Entity<HtmlView>, key: &str, value: &str, cx: &mut TestAppContext) {
        view.update(cx, |view, cx| {
            let op = StorageOp::Set {
                key: key.into(),
                value: value.into(),
            };
            view.storage(json!(key), op, cx)
        });
    }

    fn stored(data: &std::path::Path, id: &str, key: &str) -> Value {
        artifacts::data(data, id)
            .unwrap()
            .apply(&StorageOp::Get { key: key.into() })
            .unwrap()
            .0["value"]
            .clone()
    }

    /// An Artifacts tab opens an artifact whose page still names it by
    /// a name it no longer has: no other artifact is made, and the page's
    /// data goes to the one opened.
    #[gpui_kit::test]
    fn opening_an_artifact_saves_no_version(cx: &mut TestAppContext) {
        let data = data_dir(cx, "open");
        let spec = json!({"html": "<p>budget</p>", "artifact": "Budget"});
        let saved = artifacts::save(&data, "Budget", &spec, &Data::default(), false)
            .unwrap()
            .unwrap();
        let id = saved.meta.id.clone();
        let mut meta = artifacts::rename(&data, &id, "Home budget").unwrap();
        // As a rename before old names were kept left it: no alias.
        meta.aliases.clear();
        let meta_file = data.join("artifacts").join(&id).join("meta.json");
        std::fs::write(&meta_file, meta.to_json()).unwrap();
        let before = std::fs::read_to_string(&meta_file).unwrap();

        let view = cx.update(|cx| cx.new(|cx| HtmlView::artifact(&meta, 1, spec.clone(), cx)));
        assert_eq!(view.read_with(cx, |view, _| view.keeping), 0);
        set(&view, "rent", "900", cx);
        cx.run_until_parked();
        assert_eq!(artifacts::list(&data).len(), 1);
        assert_eq!(std::fs::read_to_string(&meta_file).unwrap(), before);
        assert_eq!(stored(&data, &id, "rent"), "900");
        let _ = std::fs::remove_dir_all(&data);
    }

    /// Two views of one artifact, each saving a key: both keys stay.
    #[gpui_kit::test]
    fn two_views_of_one_artifact_keep_both_keys(cx: &mut TestAppContext) {
        let data = data_dir(cx, "two-views");
        let spec = json!({"html": "<p>shared</p>"});
        let meta = artifacts::save(&data, "Shared", &spec, &Data::default(), false)
            .unwrap()
            .unwrap()
            .meta;
        let one = cx.update(|cx| cx.new(|cx| HtmlView::artifact(&meta, 1, spec.clone(), cx)));
        let two = cx.update(|cx| cx.new(|cx| HtmlView::artifact(&meta, 1, spec.clone(), cx)));
        set(&one, "a", "1", cx);
        set(&two, "b", "2", cx);
        set(&one, "c", "3", cx);
        cx.run_until_parked();
        assert_eq!(stored(&data, &meta.id, "a"), "1");
        assert_eq!(stored(&data, &meta.id, "b"), "2");
        assert_eq!(stored(&data, &meta.id, "c"), "3");
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A storage call on a deleted artifact fails, the Artifacts tab
    /// hears it, and the artifact isn't made again.
    #[gpui_kit::test]
    fn a_failed_write_reaches_the_artifacts_screen(cx: &mut TestAppContext) {
        let data = data_dir(cx, "notice");
        let spec = json!({"html": "<p>gone</p>"});
        let meta = artifacts::save(&data, "Gone", &spec, &Data::default(), false)
            .unwrap()
            .unwrap()
            .meta;
        let view = cx.update(|cx| cx.new(|cx| HtmlView::artifact(&meta, 1, spec.clone(), cx)));
        let notices = Rc::new(RefCell::new(Vec::new()));
        let log = notices.clone();
        cx.update(|cx| {
            cx.subscribe(&view, move |_, event: &DiagramEvent, _| {
                if let DiagramEvent::Notice(notice) = event {
                    log.borrow_mut().push(notice.clone());
                }
            })
            .detach()
        });
        artifacts::delete(&data, &meta.id).unwrap();
        set(&view, "k", "v", cx);
        cx.run_until_parked();
        assert!(matches!(notices.borrow().as_slice(), [Err(_)]));
        assert!(!data.join("artifacts").join(&meta.id).exists());
        let _ = std::fs::remove_dir_all(&data);
    }

    /// "Save as artifact" on two untitled panels makes two artifacts, each
    /// with what its page saved; a page kept already doesn't bring its data
    /// to the artifact a newer spec names.
    #[gpui_kit::test]
    fn save_as_artifact_never_joins_another(cx: &mut TestAppContext) {
        let data = data_dir(cx, "save-as");
        let one = cx.update(|cx| {
            cx.new(|cx| HtmlView::new(&snapshot("one", "", json!({"html": "<p>1</p>"})), cx))
        });
        let two = cx.update(|cx| {
            cx.new(|cx| HtmlView::new(&snapshot("two", "", json!({"html": "<p>2</p>"})), cx))
        });
        set(&one, "k", "one", cx);
        set(&two, "k", "two", cx);
        one.update(cx, |view, cx| view.save_as_artifact(cx));
        cx.run_until_parked();
        two.update(cx, |view, cx| view.save_as_artifact(cx));
        cx.run_until_parked();
        let listed = artifacts::list(&data);
        let mut names: Vec<&str> = listed.iter().map(|meta| meta.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["HTML", "HTML (2)"]);
        let id_one = one.read_with(cx, |view, _| view.artifact.clone()).unwrap();
        let id_two = two.read_with(cx, |view, _| view.artifact.clone()).unwrap();
        assert_eq!(stored(&data, &id_one, "k"), "one");
        assert_eq!(stored(&data, &id_two, "k"), "two");

        // The agent names another artifact for the first page.
        let next = snapshot("one", "", json!({"html": "<p>1</p>", "artifact": "Other"}));
        one.update(cx, |view, cx| view.set_snapshot(&next, true, cx));
        cx.run_until_parked();
        let other = artifacts::find(&data, "Other").unwrap();
        assert_eq!(
            one.read_with(cx, |view, _| view.artifact.clone()),
            Some(other.id.clone())
        );
        assert!(artifacts::data(&data, &other.id).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A page the agent names is kept as that artifact, and what it saves
    /// through `window.storage` lands in the artifact's `data.json`.
    #[gpui_kit::test]
    fn a_named_page_is_kept_with_what_it_saves(cx: &mut TestAppContext) {
        let data = data_dir(cx, "artifact");
        let snapshot = snapshot(
            "budget",
            "Budget",
            json!({"html": "<p>budget</p>", "artifact": "Budget"}),
        );
        let view = cx.update(|cx| cx.new(|cx| HtmlView::new(&snapshot, cx)));
        cx.run_until_parked();
        let listed = artifacts::list(&data);
        assert_eq!(listed.len(), 1);
        let id = listed[0].id.clone();
        assert_eq!(
            view.read_with(cx, |view, _| view.artifact.clone()),
            Some(id.clone())
        );
        set(&view, "rent", "900", cx);
        cx.run_until_parked();
        assert_eq!(stored(&data, &id, "rent"), "900");
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A panel closed while its page is being saved: the save is done, so
    /// every view of the artifacts still hears of it.
    #[gpui_kit::test]
    fn a_save_is_told_even_when_its_panel_closed(cx: &mut TestAppContext) {
        let data = data_dir(cx, "closed-panel");
        let told = Rc::new(RefCell::new(0));
        let count = told.clone();
        cx.update(|cx| {
            cx.observe_global::<artifacts::Changes>(move |_| *count.borrow_mut() += 1)
                .detach()
        });
        let named = json!({"html": "<p>budget</p>", "artifact": "Budget"});
        let first = snapshot("budget", "Budget", named);
        let view = cx.update(|cx| cx.new(|cx| HtmlView::new(&first, cx)));
        while artifacts::list(&data).is_empty() {
            assert!(cx.executor().tick(), "the page was never saved");
        }
        assert_eq!(*told.borrow(), 0, "closed before the panel heard of it");
        cx.update(|_| drop(view));
        cx.run_until_parked();
        assert_eq!(*told.borrow(), 1);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A panel the agent makes during a live turn with the latest page and
    /// new data refreshes the latest version; the same panel shown again
    /// from the transcript doesn't.
    #[gpui_kit::test]
    fn a_new_live_panel_refreshes_the_latest_version(cx: &mut TestAppContext) {
        let data = data_dir(cx, "new-live");
        let page = |n: u32| json!({"html": "<p>chart</p>", "artifact": "Chart", "data": {"n": n}});
        let id = artifacts::save(&data, "Chart", &page(1), &Data::default(), false)
            .unwrap()
            .unwrap()
            .meta
            .id;

        let replayed = snapshot("chart", "Chart", page(2));
        cx.update(|cx| cx.new(|cx| HtmlView::new(&replayed, cx)));
        cx.run_until_parked();
        assert_eq!(artifacts::version(&data, &id, 1).unwrap()["data"]["n"], 1);

        let live = snapshot("chart", "Chart", page(3));
        cx.update(|cx| cx.new(|cx| HtmlView::new_live(&live, cx)));
        cx.run_until_parked();
        let meta = artifacts::find(&data, "Chart").unwrap();
        assert_eq!(meta.versions.len(), 1);
        assert_eq!(artifacts::version(&data, &id, 1).unwrap()["data"]["n"], 3);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A panel the agent makes during a live turn that goes back to an
    /// earlier layout is a new version; shown again from the transcript,
    /// it adds none.
    #[gpui_kit::test]
    fn a_new_live_panel_back_to_an_earlier_layout_is_a_new_version(cx: &mut TestAppContext) {
        let data = data_dir(cx, "new-live-back");
        let first = json!({"html": "<p>H</p>", "artifact": "Chart"});
        let second = json!({"html": "<p>H2</p>", "artifact": "Chart"});
        let id = artifacts::save(&data, "Chart", &first, &Data::default(), false)
            .unwrap()
            .unwrap()
            .meta
            .id;
        artifacts::save(&data, "Chart", &second, &Data::default(), true).unwrap();

        cx.update(|cx| cx.new(|cx| HtmlView::new(&snapshot("a", "Chart", first.clone()), cx)));
        cx.run_until_parked();
        assert_eq!(artifacts::find(&data, "Chart").unwrap().versions.len(), 2);

        cx.update(|cx| cx.new(|cx| HtmlView::new_live(&snapshot("b", "Chart", first), cx)));
        cx.run_until_parked();
        let meta = artifacts::find(&data, "Chart").unwrap();
        assert_eq!(meta.latest().unwrap().number, 3);
        assert_eq!(
            artifacts::version(&data, &id, 3).unwrap()["html"],
            "<p>H</p>"
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A newer version with the same spec (a page message bumps it) is not
    /// the agent's update: no version is written and none is refreshed.
    #[gpui_kit::test]
    fn a_version_bump_with_the_same_spec_writes_nothing(cx: &mut TestAppContext) {
        let data = data_dir(cx, "same-spec");
        let spec = json!({"html": "<p>H</p>", "artifact": "Chart", "data": {"n": 1}});
        let first = snapshot("chart", "Chart", spec.clone());
        let view = cx.update(|cx| cx.new(|cx| HtmlView::new_live(&first, cx)));
        cx.run_until_parked();
        let id = view.read_with(cx, |view, _| view.artifact.clone()).unwrap();
        // The latest version now holds newer data (another panel's update).
        let newer = json!({"html": "<p>H</p>", "artifact": "Chart", "data": {"n": 2}});
        artifacts::save(&data, "Chart", &newer, &Data::default(), true).unwrap();
        let meta_file = data.join("artifacts").join(&id).join("meta.json");
        let before = std::fs::read_to_string(&meta_file).unwrap();

        let mut bumped = first.clone();
        bumped.version = 2;
        view.update(cx, |view, cx| view.set_snapshot(&bumped, false, cx));
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&meta_file).unwrap(), before);
        assert_eq!(artifacts::version(&data, &id, 1).unwrap()["data"]["n"], 2);
        assert_eq!(view.read_with(cx, |view, _| view.version), 2);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// Two clicks on "Save as artifact" before the first save is done make
    /// one artifact, and the button is gone while it runs.
    #[gpui_kit::test]
    fn save_as_artifact_twice_at_once_makes_one(cx: &mut TestAppContext) {
        let data = data_dir(cx, "save-twice");
        let view = cx.update(|cx| {
            cx.new(|cx| HtmlView::new(&snapshot("one", "", json!({"html": "<p>1</p>"})), cx))
        });
        view.update(cx, |view, cx| {
            view.save_as_artifact(cx);
            assert_eq!(view.keeping, 1);
            view.save_as_artifact(cx);
        });
        cx.run_until_parked();
        assert_eq!(artifacts::list(&data).len(), 1);
        assert_eq!(view.read_with(cx, |view, _| view.keeping), 0);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A panel still bound to a deleted artifact whose page the agent
    /// updates keeps what the page saves in memory: no artifact is made
    /// and storage calls work.
    #[gpui_kit::test]
    fn a_view_of_a_deleted_artifact_lets_go_of_it(cx: &mut TestAppContext) {
        let data = data_dir(cx, "deleted-view");
        let first = snapshot(
            "budget",
            "Budget",
            json!({"html": "<p>budget</p>", "artifact": "Budget"}),
        );
        let view = cx.update(|cx| cx.new(|cx| HtmlView::new(&first, cx)));
        cx.run_until_parked();
        let id = view.read_with(cx, |view, _| view.artifact.clone()).unwrap();
        artifacts::delete(&data, &id).unwrap();

        let mut next = snapshot(
            "budget",
            "Budget",
            json!({"html": "<p>budget</p>", "artifact": "Budget", "data": {"n": 2}}),
        );
        next.version = 2;
        view.update(cx, |view, cx| view.set_snapshot(&next, false, cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.artifact.clone()), None);
        assert!(artifacts::list(&data).is_empty());
        set(&view, "k", "v", cx);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.storage_error.is_none());
            assert!(!view.data.is_empty());
        });
        let _ = std::fs::remove_dir_all(&data);
    }

    /// Deleting an artifact while its panel is open: the page's next
    /// storage call goes on in memory instead of failing.
    #[gpui_kit::test]
    fn a_panel_lets_go_of_an_artifact_deleted_while_open(cx: &mut TestAppContext) {
        let data = data_dir(cx, "deleted-open");
        let first = snapshot(
            "tally",
            "Tally",
            json!({"html": "<p>tally</p>", "artifact": "Tally"}),
        );
        let view = cx.update(|cx| cx.new(|cx| HtmlView::new(&first, cx)));
        cx.run_until_parked();
        let id = view.read_with(cx, |view, _| view.artifact.clone()).unwrap();
        artifacts::delete(&data, &id).unwrap();
        set(&view, "k", "v", cx);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.artifact, None);
            assert!(view.storage_error.is_none());
            assert!(!view.data.is_empty());
        });
        assert!(!data.join("artifacts").join(&id).exists());
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A failed storage call shows until a later one works.
    #[gpui_kit::test]
    fn a_storage_failure_clears_when_storage_works_again(cx: &mut TestAppContext) {
        let data = data_dir(cx, "storage-error");
        let first = snapshot(
            "tracker",
            "Tracker",
            json!({"html": "<p>tracker</p>", "artifact": "Tracker"}),
        );
        let view = cx.update(|cx| cx.new(|cx| HtmlView::new(&first, cx)));
        cx.run_until_parked();
        let id = view.read_with(cx, |view, _| view.artifact.clone()).unwrap();
        // A folder where data.json goes: the artifact is there, its data
        // can't be read.
        let blocker = data.join("artifacts").join(&id).join("data.json");
        std::fs::create_dir_all(&blocker).unwrap();
        set(&view, "k", "1", cx);
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.storage_error.is_some()));
        assert_eq!(
            view.read_with(cx, |view, _| view.artifact.clone()),
            Some(id.clone())
        );

        std::fs::remove_dir_all(&blocker).unwrap();
        set(&view, "k", "2", cx);
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.storage_error.is_none()));
        assert_eq!(stored(&data, &id, "k"), "2");
        let _ = std::fs::remove_dir_all(&data);
    }

    fn answer(view: &Entity<HtmlView>, result: Result<u64, String>, cx: &mut TestAppContext) {
        let outcome = Outcome {
            id: "page".into(),
            version: 1,
            result,
        };
        view.update(cx, |view, cx| view.outcome(&outcome, cx));
    }

    /// A page's message waits for the extension's answer; a rejection
    /// keeps it for Retry, an acceptance adopts the new version.
    #[gpui::test]
    fn a_page_message_waits_for_the_answer_and_can_be_retried(cx: &mut TestAppContext) {
        let snapshot = Snapshot {
            id: "page".into(),
            version: 1,
            kind: "html".into(),
            title: "Page".into(),
            spec: json!({"html": "<p>hi</p>"}),
            closed: false,
        };
        let view = cx.update(|cx| cx.new(|cx| HtmlView::new(&snapshot, cx)));
        let sends = Rc::new(RefCell::new(Vec::new()));
        let log = sends.clone();
        cx.update(|cx| {
            cx.subscribe(&view, move |_, event: &DiagramEvent, _| {
                if let DiagramEvent::Send(command) = event {
                    log.borrow_mut().push(command.clone());
                }
            })
            .detach()
        });
        // As `receive` leaves it for a `ui/message` (no live page here).
        view.update(cx, |view, _| {
            view.in_flight = Some(Sending::Message(PageMessage {
                id: Some(json!(7)),
                version: 1,
                command: COMMAND.into(),
            }));
            view.send = SendState::Sending {
                version: 1,
                spec: (),
            };
        });

        answer(&view, Err("No agent is running".into()), cx);
        // The command's own completion comes after and changes nothing.
        view.update(cx, |view, cx| view.sent(Ok(()), cx));
        view.read_with(cx, |view, _| {
            assert!(matches!(&view.send, SendState::Failed(e) if e == "No agent is running"));
            assert!(view.unsent.is_some() && view.in_flight.is_none());
        });

        view.update(cx, |view, cx| view.retry(cx));
        assert_eq!(*sends.borrow(), vec![COMMAND.to_string()]);
        // An answer about another version is ignored.
        view.update(cx, |view, cx| {
            let other = Outcome {
                id: "page".into(),
                version: 4,
                result: Ok(5),
            };
            view.outcome(&other, cx)
        });
        view.read_with(cx, |view, _| {
            assert!(matches!(view.send, SendState::Sending { .. }));
        });

        answer(&view, Ok(2), cx);
        view.update(cx, |view, cx| view.sent(Ok(()), cx));
        view.read_with(cx, |view, _| {
            assert!(matches!(view.send, SendState::Sent));
            assert_eq!(view.version, 2);
            assert!(view.unsent.is_none() && view.in_flight.is_none());
        });
    }
}
