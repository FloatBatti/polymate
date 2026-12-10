//! Use from the phone: one card that walks this computer through what phone
//! access needs (Tailscale installed and connected, MagicDNS with HTTPS,
//! this machine the host, phone access on, `tailscale serve`), each step
//! with how it stands and the one action that moves it on, then the phone's
//! address as a QR. Tailscale is read by this machine's server
//! (`phone_setup`); asked when Configuration opens, on Check again, after
//! `tailscale serve`, and whenever phone access starts or stops serving.

use gentle_core::remote_machines::THIS_MACHINE;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::remote::relay::{PhoneRun, TailscaleState};

use super::SettingsView;
use super::layout::section_described;
use crate::features::remote;
use crate::shared::{language, qr, ui};

/// Where Tailscale is downloaded, for this computer and the phone.
const DOWNLOAD: &str = "https://tailscale.com/download";
/// Where MagicDNS and HTTPS certificates are switched on for the tailnet.
const DNS_CONSOLE: &str = "https://login.tailscale.com/admin/dns";

/// One thing phone access needs, in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Install,
    SignIn,
    Https,
    Host,
    PhoneAccess,
    Serve,
}

impl Step {
    const ALL: [Step; 6] = [
        Step::Install,
        Step::SignIn,
        Step::Https,
        Step::Host,
        Step::PhoneAccess,
        Step::Serve,
    ];

    /// Its texts' catalog keys: title, hint, and its action's label.
    fn keys(self) -> [&'static str; 3] {
        match self {
            Step::Install => [
                "settings.remote.phone.install.title",
                "settings.remote.phone.install.hint",
                "settings.remote.phone.install.action",
            ],
            Step::SignIn => [
                "settings.remote.phone.sign_in.title",
                "settings.remote.phone.sign_in.hint",
                "settings.remote.phone.sign_in.action",
            ],
            Step::Https => [
                "settings.remote.phone.https.title",
                "settings.remote.phone.https.hint",
                "settings.remote.phone.https.action",
            ],
            Step::Host => [
                "settings.remote.phone.host.title",
                "settings.remote.phone.host.hint",
                "settings.remote.phone.host.action",
            ],
            Step::PhoneAccess => [
                "settings.remote.phone.web.title",
                "settings.remote.phone.web.hint",
                "settings.remote.phone.web.action",
            ],
            Step::Serve => [
                "settings.remote.phone.serve.title",
                "settings.remote.phone.serve.hint",
                "settings.remote.phone.serve.action",
            ],
        }
    }
}

/// What the steps are read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Facts {
    pub tailscale: TailscaleState,
    /// MagicDNS and HTTPS certificates are on for the tailnet.
    pub https: bool,
    /// This machine is the host.
    pub host: bool,
    /// Phone access serves (on, and no error).
    pub serving: bool,
    /// `tailscale serve` forwards HTTPS to it.
    pub served: bool,
}

impl Facts {
    pub(super) fn done(&self, step: Step) -> bool {
        match step {
            Step::Install => self.tailscale != TailscaleState::Missing,
            Step::SignIn => self.tailscale == TailscaleState::Running,
            Step::Https => self.https,
            Step::Host => self.host,
            Step::PhoneAccess => self.serving,
            Step::Serve => self.served,
        }
    }

    /// The first step not done, the one whose action is offered; `None`
    /// once every step is, and the phone can open the address.
    pub(super) fn next(&self) -> Option<Step> {
        Step::ALL.into_iter().find(|step| !self.done(*step))
    }
}

impl SettingsView {
    /// The card, first on Remote access; a line saying so while this
    /// machine's server isn't connected.
    pub(super) fn remote_phone_setup_section(&self, cx: &mut Context<Self>) -> Div {
        let card = section_described(
            IconName::Smartphone,
            language::text(cx, "settings.remote.phone.section"),
            language::text(cx, "settings.remote.phone.description"),
        );
        let Some(state) = remote::get(cx) else {
            return card;
        };
        // Read out of the global first: drawing borrows `cx` again.
        let asking = state.phone_asking();
        let setup = state
            .phone_setup()
            .map(|setup| (setup.status.clone(), setup.qr.clone()));
        let web = state.web().cloned();
        let host = state.host() == Some(THIS_MACHINE);
        // Another machine is the host: making this one the host makes it
        // step down, so the step says so before the person does it.
        let other_host = state.host().filter(|key| *key != THIS_MACHINE).map(|key| {
            state
                .machines()
                .iter()
                .find(|machine| machine.saved.fingerprint == key)
                .map_or_else(|| key.to_string(), |machine| machine.saved.name.clone())
        });
        let this_machine = state
            .machines()
            .iter()
            .find(|machine| machine.saved.is_this_machine())
            .map(|machine| machine.saved.fingerprint.clone());
        let phone_error = state.phone_error().map(str::to_string);
        if state.tailnet_on().is_none() {
            return card.child(note(language::text(cx, "settings.remote.phone.offline")));
        }
        // A server older than `phone_setup` answers it "unknown message
        // type": what to do about it, rather than its words.
        let phone_error = phone_error.map(|why| {
            if why.starts_with("unknown message type") {
                language::text(cx, "settings.remote.phone.server_old")
            } else {
                why
            }
        });
        let check = Button::new("remote-phone-check")
            .ghost()
            .small()
            .icon(Icon::new(IconName::RefreshCw))
            .label(language::text(cx, "settings.remote.phone.check"))
            .loading(asking)
            .disabled(asking)
            .on_click(|_, _, cx| remote::ask_phone_setup(None, cx));
        let Some((status, qr)) = setup else {
            let waiting = if asking {
                "settings.remote.phone.checking"
            } else {
                "settings.remote.phone.not_checked"
            };
            return card
                .child(note(language::text(cx, waiting)))
                .children(phone_error.map(|why| div().pt_2().child(error_line(why))))
                .child(h_flex().pt_2().child(check));
        };
        let facts = Facts {
            tailscale: status.tailscale,
            https: status.https,
            host,
            serving: web
                .as_ref()
                .is_some_and(|web| web.on && web.error.is_none()),
            served: status.served,
        };
        let next = facts.next();
        let web_error = web.filter(|web| web.on).and_then(|web| web.error);
        let failed = status.error.clone();
        let link = status.link.clone();
        // `https://<name>/` forwards elsewhere already: Serve replaces it.
        let occupied = status.occupied.clone().map(|proxy| {
            language::text(cx, "settings.remote.phone.serve.occupied")
                .replace("{name}", status.name.as_deref().unwrap_or_default())
                .replace("{}", &proxy)
        });
        let mut steps = v_flex().pt_3().gap_3();
        for (index, step) in Step::ALL.into_iter().enumerate() {
            let done = facts.done(step);
            let current = next == Some(step);
            let action = current
                .then(|| self.phone_action(step, this_machine.clone(), occupied.is_some(), cx));
            let extra = match step {
                Step::Host if current => {
                    let other = other_host.as_deref().map(|name| {
                        warning(
                            language::text(cx, "settings.remote.phone.host.other")
                                .replace("{}", name),
                        )
                    });
                    let windows = cfg!(windows).then(|| {
                        warning(language::text(cx, "settings.remote.machines.host_windows"))
                    });
                    (other.is_some() || windows.is_some())
                        .then(|| v_flex().gap_2().children(other).children(windows))
                }
                // Linux connects as root: the command to run by hand.
                Step::SignIn if current => {
                    let failed = failed.clone().map(error_line);
                    let by_hand = cfg!(target_os = "linux")
                        .then(|| command_row("remote-phone-up", "sudo tailscale up", cx));
                    (failed.is_some() || by_hand.is_some())
                        .then(|| v_flex().gap_2().children(failed).children(by_hand))
                }
                Step::PhoneAccess if current => web_error.clone().map(error_line),
                Step::Serve if current => {
                    let occupied = occupied.clone().map(warning);
                    let failed = failed.clone().map(error_line);
                    (occupied.is_some() || failed.is_some())
                        .then(|| v_flex().gap_2().children(occupied).children(failed))
                }
                _ => None,
            };
            // The page Tailscale named (its sign-in, or enabling Serve).
            let link = (current && matches!(step, Step::SignIn | Step::Serve))
                .then(|| link.clone())
                .flatten()
                .map(|link| {
                    Button::new("remote-phone-link")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::ExternalLink))
                        .label(language::text(cx, "settings.remote.phone.open_link"))
                        .on_click(move |_, _, cx| cx.open_url(&link))
                });
            let [title, hint, _] = step.keys();
            steps = steps.child(step_row(
                index + 1,
                done,
                current,
                language::text(cx, title),
                language::text(cx, hint),
                extra,
                action,
                link,
            ));
        }
        let card = card.child(steps);
        let ready = next
            .is_none()
            .then(|| self.phone_ready(status.url().unwrap_or_default(), qr, cx));
        card.children(ready)
            .children(phone_error.map(|why| div().pt_3().child(error_line(why))))
            .child(h_flex().pt_3().child(check))
    }

    /// The one action that moves `step` on. With `occupied` (the phone's
    /// address already forwards elsewhere), Serve is offered as Replace it,
    /// and not as the obvious next click.
    fn phone_action(
        &self,
        step: Step,
        this_machine: Option<String>,
        occupied: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button =
            |id: &'static str, icon: IconName, key: &'static str, cx: &mut Context<Self>| {
                Button::new(id)
                    .primary()
                    .small()
                    .icon(Icon::new(icon))
                    .label(language::text(cx, key))
            };
        match step {
            Step::Install => button(
                "remote-phone-install",
                IconName::Download,
                Step::Install.keys()[2],
                cx,
            )
            .on_click(|_, _, cx| cx.open_url(DOWNLOAD))
            .into_any_element(),
            Step::SignIn => {
                let asking = remote::get(cx).is_some_and(|state| state.phone_asking());
                button(
                    "remote-phone-connect",
                    IconName::LogIn,
                    Step::SignIn.keys()[2],
                    cx,
                )
                .loading(asking)
                .disabled(asking)
                .on_click(|_, _, cx| remote::ask_phone_setup(Some(PhoneRun::Connect), cx))
                .into_any_element()
            }
            Step::Https => button(
                "remote-phone-console",
                IconName::ExternalLink,
                Step::Https.keys()[2],
                cx,
            )
            .on_click(|_, _, cx| cx.open_url(DNS_CONSOLE))
            .into_any_element(),
            Step::Host => button(
                "remote-phone-host",
                IconName::Crown,
                Step::Host.keys()[2],
                cx,
            )
            .disabled(this_machine.is_none())
            .on_click(move |_, window, cx| {
                let Some(fingerprint) = this_machine.as_deref() else {
                    return;
                };
                if let Err(why) = remote::make_host(fingerprint, cx) {
                    window.push_notification(Notification::warning(why), cx);
                }
            })
            .into_any_element(),
            Step::PhoneAccess => button(
                "remote-phone-web",
                IconName::Power,
                Step::PhoneAccess.keys()[2],
                cx,
            )
            .on_click(|_, _, cx| remote::set_web(true, cx))
            .into_any_element(),
            Step::Serve => {
                let asking = remote::get(cx).is_some_and(|state| state.phone_asking());
                let label = if occupied {
                    "settings.remote.phone.serve.replace"
                } else {
                    Step::Serve.keys()[2]
                };
                button("remote-phone-serve", IconName::Lock, label, cx)
                    .when(occupied, |button| button.secondary())
                    .loading(asking)
                    .disabled(asking)
                    .on_click(|_, _, cx| remote::ask_phone_setup(Some(PhoneRun::Serve), cx))
                    .into_any_element()
            }
        }
    }

    /// Every step done: the phone's address as a QR, with Copy.
    fn phone_ready(
        &self,
        url: String,
        qr: Option<std::rc::Rc<qr::Qr>>,
        cx: &mut Context<Self>,
    ) -> Div {
        let copied = language::text(cx, "session.view.copied");
        h_flex()
            .pt_4()
            .gap_4()
            .flex_wrap()
            .items_start()
            .children(qr.map(|qr| qr::view(qr, rems(184. / 16.))))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(rems(200. / 16.))
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(ui::fg())
                            .child(language::text(cx, "settings.remote.phone.ready.title")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(language::text(cx, "settings.remote.phone.ready.hint")),
                    )
                    .child(
                        div()
                            .id("remote-phone-url")
                            .p_2()
                            .rounded_md()
                            .bg(ui::well())
                            .text_size(ui::code_rems(12.))
                            .font_family(ui::mono())
                            .text_color(ui::fg())
                            .child(url.clone()),
                    )
                    .child(
                        h_flex().child(
                            Button::new("remote-phone-copy")
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::Copy))
                                .label(language::text(cx, "settings.remote.phone.copy"))
                                .on_click(move |_, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                                    window.push_notification(
                                        Notification::success(copied.clone()),
                                        cx,
                                    );
                                }),
                        ),
                    ),
            )
    }
}

/// A step: its number (a check once done), title, hint, and, while it is
/// the next one, what it needs and its action.
#[allow(clippy::too_many_arguments)]
fn step_row(
    number: usize,
    done: bool,
    current: bool,
    title: String,
    hint: String,
    extra: Option<Div>,
    action: Option<AnyElement>,
    link: Option<Button>,
) -> Div {
    let mark = if done {
        Icon::new(IconName::CircleCheck)
            .small()
            .text_color(ui::success())
            .into_any_element()
    } else {
        div()
            .w(rems(1.))
            .text_xs()
            .text_center()
            .text_color(if current { ui::accent() } else { ui::faint() })
            .child(number.to_string())
            .into_any_element()
    };
    h_flex()
        .gap_3()
        .items_start()
        .child(div().pt(px(2.)).flex_none().child(mark))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .text_color(if done || current {
                            ui::fg()
                        } else {
                            ui::muted()
                        })
                        .child(title),
                )
                .when(current, |column| {
                    column
                        .child(div().text_xs().text_color(ui::muted()).child(hint))
                        .children(extra)
                        .when(action.is_some() || link.is_some(), |column| {
                            column.child(
                                h_flex()
                                    .pt_1()
                                    .gap_2()
                                    .flex_wrap()
                                    .children(action)
                                    .children(link),
                            )
                        })
                }),
        )
}

fn note(text: String) -> Div {
    div().pt_2().text_xs().text_color(ui::muted()).child(text)
}

fn warning(text: String) -> Div {
    h_flex()
        .gap_2()
        .items_start()
        .text_xs()
        .text_color(ui::warning())
        .child(Icon::new(IconName::CircleAlert).xsmall().flex_none())
        .child(div().flex_1().min_w_0().child(text))
}

fn error_line(text: String) -> Div {
    h_flex()
        .gap_2()
        .items_start()
        .text_xs()
        .text_color(ui::danger())
        .child(Icon::new(IconName::CircleAlert).xsmall().flex_none())
        .child(div().flex_1().min_w_0().child(text))
}

/// `command` in a well, with Copy.
fn command_row(id: &'static str, command: &'static str, cx: &mut App) -> Div {
    let copied = language::text(cx, "session.view.copied");
    h_flex()
        .gap_2()
        .flex_wrap()
        .child(
            div()
                .p_2()
                .rounded_md()
                .bg(ui::well())
                .text_size(ui::code_rems(12.))
                .font_family(ui::mono())
                .text_color(ui::fg())
                .child(command),
        )
        .child(
            Button::new(id)
                .ghost()
                .small()
                .icon(Icon::new(IconName::Copy))
                .label(language::text(cx, "settings.remote.phone.copy"))
                .on_click(move |_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
                    window.push_notification(Notification::success(copied.clone()), cx);
                }),
        )
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui_kit's own `test` attribute would come with it.
    use super::{Facts, Step, TailscaleState};

    fn facts() -> Facts {
        Facts {
            tailscale: TailscaleState::Running,
            https: true,
            host: true,
            serving: true,
            served: true,
        }
    }

    /// The next step is the first not done, in the order phone access needs
    /// them; none once all are.
    #[test]
    fn the_next_step_is_the_first_not_done() {
        assert_eq!(facts().next(), None);
        let missing = Facts {
            tailscale: TailscaleState::Missing,
            ..facts()
        };
        assert_eq!(missing.next(), Some(Step::Install));
        let stopped = Facts {
            tailscale: TailscaleState::Stopped,
            ..facts()
        };
        assert_eq!(stopped.next(), Some(Step::SignIn));
        assert_eq!(
            Facts {
                https: false,
                ..facts()
            }
            .next(),
            Some(Step::Https)
        );
        assert_eq!(
            Facts {
                host: false,
                ..facts()
            }
            .next(),
            Some(Step::Host)
        );
        assert_eq!(
            Facts {
                serving: false,
                served: false,
                ..facts()
            }
            .next(),
            Some(Step::PhoneAccess)
        );
        assert_eq!(
            Facts {
                served: false,
                ..facts()
            }
            .next(),
            Some(Step::Serve)
        );
        // A later step done early still counts as done.
        let early = Facts {
            tailscale: TailscaleState::Missing,
            host: true,
            ..facts()
        };
        assert!(early.done(Step::Host));
        assert_eq!(early.next(), Some(Step::Install));
    }

    /// Every step has its title and hint, and each action its label, in
    /// every catalog.
    #[test]
    fn every_step_is_worded() {
        for catalog in ["en", "es"] {
            let text = std::fs::read_to_string(format!(
                "{}/../core/locales/{catalog}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap();
            let keys: serde_json::Value = serde_json::from_str(&text).unwrap();
            for step in Step::ALL {
                for key in step.keys() {
                    assert!(keys[key].is_string(), "{catalog}: {key}");
                }
            }
        }
    }
}
