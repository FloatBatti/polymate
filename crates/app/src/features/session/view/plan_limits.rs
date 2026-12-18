//! The composer's plan-limits chip: the session's subscription windows
//! ("Plan usage limits · plus", one row per window with its reset clock),
//! just after the effort picker, sharing the Usage screen's data. A profile
//! that routes to several providers lists each one, most pressing first.

use crate::shared::button::ActionButton;
use std::collections::BTreeMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use gentle_core::usage::subscription::{
    LimitTone, ProviderUsage, ResetClock, UsageWindow, WindowKind, limit_tone, reset_clock,
    reset_clock_label, same_subscription, scope_usage, window_display_label, window_kind,
    windows_by_length,
};
use pi_rpc::desktop_rpc::{ProviderUsage as RpcProviderUsage, UsageStatus};

use super::activity::{ChipHeaderAction, ChipPopoverOptions, chip_popover};
use super::live::RateLimit;
use crate::features::session::SessionView;
use crate::features::usage::{
    local_offset_secs, now_ms, rpc_provider_title, rpc_provider_to_core, updated_minutes,
};
use crate::shared::language;
use crate::shared::ui;

/// An older Shell keeps its windows out of Desktop RPC: the popover says so
/// instead of inventing rows.
const LEGACY_KEY: &str = "session.plan.legacy";
/// How often a hidden plan-limits chip asks for the usage again.
const PLAN_SEED_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
/// A Shell that offers the methods but has not reported windows yet.
const NO_DATA_KEY: &str = "session.plan.no_data";

/// One window row of the plan-limits card.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlanRow {
    /// "5-hour limit", "Weekly · all models", "period" (NaN's billing-period
    /// allowance).
    pub(super) label: String,
    /// "resets at 5:30 p.m." today, "resets Sun 6:00 a.m." later, "" unknown.
    pub(super) reset: String,
    pub(super) percent: i64,
    /// What the window is and when it resets, for [`PlanWords`] to write.
    pub(super) kind: WindowKind,
    pub(super) resets: Option<ResetClock>,
    /// Its reset passed since its numbers came (they come with a reply):
    /// it started over, so it reads as reset at 0%.
    pub(super) renewed: bool,
}

/// What the plan-limits chip shows, as plain values so the decision is
/// testable without a session.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlanChip {
    /// The most-used window's percent: the trigger's label and tone.
    pub(super) percent: i64,
    /// The provider's plan, when it reports one ("Plan usage limits · plus").
    pub(super) plan: Option<String>,
    /// One row per window, shortest first. Empty when only the legacy
    /// notices exist.
    pub(super) rows: Vec<PlanRow>,
    /// Freshness of the structured data ("updated 3m ago", "stale", …).
    pub(super) status_line: Option<PlanStatus>,
    /// When there are no structured windows, the key of the one line the
    /// popover shows.
    pub(super) fallback_line: Option<&'static str>,
    /// A profile routed to several providers: one entry each, most pressing
    /// first. Empty for a single provider, whose windows are `rows`.
    pub(super) providers: Vec<PlanProvider>,
}

/// One provider of a mixed profile's card: its most-used window.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlanProvider {
    /// "Claude Code · bridge · max".
    pub(super) title: String,
    pub(super) row: PlanRow,
    pub(super) status_line: PlanStatus,
}

/// The freshness line under the rows: the shared helper's own text while the
/// data is good, or the state the app names itself.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum PlanStatus {
    /// Updated this many minutes ago ("updated 2m ago").
    Updated(i64),
    Updating,
    Stale,
    Failed,
    Unavailable,
}

/// The chip's texts in the interface language: row labels, reset clocks
/// and freshness lines.
pub(super) struct PlanWords {
    five_hours: String,
    week: String,
    model_week: String,
    period: String,
    resets_at: String,
    resets_on: String,
    renewed: String,
    weekdays: [String; 7],
    updated_now: String,
    updated_prefix: String,
    updated_suffix: String,
    updating: String,
    stale: String,
    failed: String,
    unavailable: String,
}

impl PlanWords {
    /// The words `text` gives for each key.
    pub(super) fn read(text: impl Fn(&'static str) -> String) -> Self {
        Self {
            five_hours: text("session.plan.window.five_hours"),
            week: text("session.plan.window.week"),
            model_week: text("session.plan.window.model_week"),
            period: text("session.plan.window.period"),
            resets_at: text("session.plan.resets_at"),
            resets_on: text("session.plan.resets_on"),
            renewed: text("session.plan.renewed"),
            weekdays: [
                text("session.plan.weekday.sun"),
                text("session.plan.weekday.mon"),
                text("session.plan.weekday.tue"),
                text("session.plan.weekday.wed"),
                text("session.plan.weekday.thu"),
                text("session.plan.weekday.fri"),
                text("session.plan.weekday.sat"),
            ],
            updated_now: text("usage.card.updated_now"),
            updated_prefix: text("usage.card.updated_prefix"),
            updated_suffix: text("usage.card.updated_suffix"),
            updating: text("session.plan.updating"),
            stale: text("session.plan.stale"),
            failed: text("session.plan.failed"),
            unavailable: text("session.plan.unavailable"),
        }
    }

    fn of(cx: &App) -> Self {
        Self::read(|key| language::text(cx, key))
    }

    /// The row's label: "5-hour limit", "Weekly · all models", …
    pub(super) fn label(&self, row: &PlanRow) -> String {
        match &row.kind {
            WindowKind::Period => self.period.clone(),
            WindowKind::FiveHours => self.five_hours.clone(),
            WindowKind::Week => self.week.clone(),
            WindowKind::ModelWeek(model) => format!("{} {model}", self.model_week),
            WindowKind::Named(label) => label.clone(),
        }
    }

    /// When the row's window resets: "resets at 5:30 p.m.", "resets Sun
    /// 6:00 a.m.", or nothing.
    pub(super) fn reset(&self, row: &PlanRow) -> String {
        if row.renewed {
            return self.renewed.clone();
        }
        match &row.resets {
            None => String::new(),
            Some(ResetClock {
                weekday: None,
                clock,
            }) => format!("{} {clock}", self.resets_at),
            Some(ResetClock {
                weekday: Some(day),
                clock,
            }) => format!("{} {} {clock}", self.resets_on, self.weekdays[*day]),
        }
    }

    /// The freshness line.
    pub(super) fn status(&self, status: &PlanStatus) -> String {
        match status {
            PlanStatus::Updated(minutes) if *minutes < 1 => self.updated_now.clone(),
            PlanStatus::Updated(minutes) => {
                format!("{} {minutes}{}", self.updated_prefix, self.updated_suffix)
            }
            PlanStatus::Updating => self.updating.clone(),
            PlanStatus::Stale => self.stale.clone(),
            PlanStatus::Failed => self.failed.clone(),
            PlanStatus::Unavailable => self.unavailable.clone(),
        }
    }

    /// `row` with its label and reset written in these words.
    fn localize(&self, row: PlanRow) -> PlanRow {
        PlanRow {
            label: self.label(&row),
            reset: self.reset(&row),
            ..row
        }
    }
}

/// What the composer's plan-limits chip shows for this session, from the
/// providers it spends from (`scope`: its model's provider, then its
/// profile's routes). One provider with windows: the trigger percent from
/// its most-used window and the card rows ordered shortest first. Several:
/// one entry each with its most-used window, most pressing first, the
/// trigger showing the first. None: the legacy notices' highest percent over
/// an honest fallback line. `None` hides the chip: nothing reports plan
/// usage at all, or the legacy limit chips (visible on the activity line)
/// are what would feed it, so no percent is duplicated.
/// `usage` as it stands `now`: a window whose reset passed since its
/// numbers came has started over, so it holds nothing yet (its reset kept,
/// for its row to say so).
fn renewed(mut usage: ProviderUsage, now: i64) -> ProviderUsage {
    for limit in &mut usage.limits {
        for window in &mut limit.windows {
            if window.reset_at.is_some_and(|at| at <= now) {
                window.used_percent = 0.0;
            }
        }
    }
    usage
}

pub(super) fn plan_chip(
    providers: &[RpcProviderUsage],
    legacy_snapshot: bool,
    legacy_chips_shown: bool,
    rate_limits: &BTreeMap<String, RateLimit>,
    scope: &[String],
    offset_secs: i64,
    now: i64,
) -> Option<PlanChip> {
    // Only the providers this session spends from are converted.
    let reported: Vec<&RpcProviderUsage> = providers
        .iter()
        .filter(|provider| {
            scope
                .iter()
                .any(|scoped| same_subscription(scoped, &provider.provider))
        })
        .collect();
    let usages: Vec<ProviderUsage> = reported
        .iter()
        .map(|provider| renewed(rpc_provider_to_core(provider, now), now))
        .collect();
    let entries = scope_usage(scope, &usages);
    let percent = |value: f64| value.round().clamp(0.0, 100.0) as i64;
    let row = |window: &UsageWindow| PlanRow {
        label: window_display_label(window),
        reset: reset_clock_label(window.reset_at, now, offset_secs),
        percent: percent(window.used_percent),
        kind: window_kind(window),
        resets: reset_clock(window.reset_at, now, offset_secs),
        renewed: window.reset_at.is_some_and(|at| at <= now),
    };
    let status_line = |index: usize| match reported[index].status {
        UsageStatus::Ok => PlanStatus::Updated(updated_minutes(usages[index].fetched_at, now)),
        UsageStatus::Pending => PlanStatus::Updating,
        UsageStatus::Stale => PlanStatus::Stale,
        UsageStatus::Failed => PlanStatus::Failed,
        UsageStatus::Unavailable => PlanStatus::Unavailable,
    };
    match entries.as_slice() {
        [] => {}
        [only] => {
            let core = &usages[only.index];
            return Some(PlanChip {
                percent: percent(only.most_used.used_percent),
                plan: core.plan.clone(),
                status_line: Some(status_line(only.index)),
                rows: windows_by_length(&core.limits).iter().map(row).collect(),
                fallback_line: None,
                providers: Vec::new(),
            });
        }
        [first, ..] => {
            return Some(PlanChip {
                percent: percent(first.most_used.used_percent),
                plan: None,
                rows: Vec::new(),
                status_line: None,
                fallback_line: None,
                providers: entries
                    .iter()
                    .map(|entry| {
                        let core = &usages[entry.index];
                        let name = rpc_provider_title(&core.provider);
                        PlanProvider {
                            title: match &core.plan {
                                Some(plan) => format!("{name} · {plan}"),
                                None => name.to_string(),
                            },
                            row: row(&entry.most_used),
                            status_line: status_line(entry.index),
                        }
                    })
                    .collect(),
            });
        }
    }
    // No structured windows: the legacy notices decide, but only when the
    // activity line is not already showing them as limit chips (one number,
    // never the same percent twice).
    if legacy_chips_shown {
        return None;
    }
    let percent = rate_limits.values().map(|notice| notice.percent).max()?;
    Some(PlanChip {
        percent: i64::from(percent),
        plan: None,
        rows: Vec::new(),
        status_line: None,
        fallback_line: Some(if legacy_snapshot {
            LEGACY_KEY
        } else {
            NO_DATA_KEY
        }),
        providers: Vec::new(),
    })
}

/// A row's meter fill and percent color, from the shared 80/95 thresholds.
fn row_color(percent: i64) -> Hsla {
    match limit_tone(percent as f64) {
        LimitTone::Danger => ui::danger(),
        LimitTone::Warning => ui::warning(),
        LimitTone::Calm => ui::muted(),
    }
}

/// One window row: its label, reset clock and percent over a meter.
fn plan_row(row: &PlanRow) -> Div {
    let color = row_color(row.percent);
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(row.label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(ui::faint())
                        .child(row.reset.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(ui::code_rems(12.))
                        .font_family(ui::mono())
                        .text_color(color)
                        .child(format!("{}%", row.percent)),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(ui::well())
                .border_1()
                .border_color(ui::border())
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative((row.percent as f32 / 100.0).min(1.0)))
                        .rounded_full()
                        .bg(color),
                ),
        )
}

impl SessionView {
    /// The plan-limits chip, inside the composer's box just after the effort
    /// picker: the plan usage of the providers this session spends from,
    /// toned by the shared 80/95 thresholds. With several, the trigger shows
    /// the most pressing and how many more there are (not when `compact`);
    /// the card lists them all. While it has nothing to show and the session
    /// has a model, it asks for the subscription usage itself — outside the
    /// render pass, at most once per [`PLAN_SEED_EVERY`] (seeding is
    /// idempotent, like the Usage screen's).
    pub(super) fn render_plan_limits_chip(
        &self,
        legacy_chips_shown: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<Popover> {
        let (providers, legacy) = self.plan_providers(cx);
        let chip = plan_chip(
            &providers,
            legacy,
            legacy_chips_shown,
            &self.extension.rate_limits,
            &self.usage_scope(),
            *self.local_offset.get_or_init(local_offset_secs),
            now_ms(),
        );
        let Some(chip) = chip else {
            // Hidden without data, so its card can't open to ask for it: once
            // the session has a model, ask here (seeding is idempotent and a
            // no-op on Shells without the method), throttled.
            if self.models.current.is_some() && !self.claude() {
                self.ask_plan_usage(cx);
            }
            return None;
        };
        let weak = cx.entity().downgrade();
        let color = row_color(chip.percent);
        let more = chip.providers.len().saturating_sub(1);
        let title: SharedString = match &chip.plan {
            Some(plan) => format!(
                "{} {plan}",
                language::text(cx, "session.plan.with_plan.prefix")
            )
            .into(),
            None if more > 0 => format!(
                "{} {} {}",
                language::text(cx, "session.plan.with_plan.prefix"),
                more + 1,
                language::text(cx, "session.plan.providers_suffix")
            )
            .into(),
            None => language::text(cx, "session.plan.title").into(),
        };
        let label = if more > 0 && !compact {
            format!("{}% +{more}", chip.percent)
        } else {
            format!("{}%", chip.percent)
        };
        // The card's body is drawn again on every frame, so its text is read
        // here, while the context is still in hand.
        let words = PlanWords::of(cx);
        let rows: Vec<PlanRow> = chip
            .rows
            .into_iter()
            .map(|row| words.localize(row))
            .collect();
        let fallback = chip.fallback_line.map(|key| language::text(cx, key));
        let status_line = chip.status_line.as_ref().map(|status| words.status(status));
        let provider_status: Vec<String> = chip
            .providers
            .iter()
            .map(|provider| words.status(&provider.status_line))
            .collect();
        let providers: Vec<PlanProvider> = chip
            .providers
            .into_iter()
            .map(|provider| PlanProvider {
                row: words.localize(provider.row),
                ..provider
            })
            .collect();
        let body = move || {
            let mut items: Vec<AnyElement> = rows
                .iter()
                .map(|row| plan_row(row).into_any_element())
                .collect();
            // A mixed profile: each provider's most-used window under its
            // name and freshness.
            items.extend(
                providers
                    .iter()
                    .zip(&provider_status)
                    .map(|(provider, status)| {
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(ui::fg())
                                            .child(provider.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(ui::faint())
                                            .child(status.clone()),
                                    ),
                            )
                            .child(plan_row(&provider.row))
                            .into_any_element()
                    }),
            );
            if let Some(line) = fallback.clone() {
                items.push(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(line)
                        .into_any_element(),
                );
            }
            if let Some(line) = status_line.clone() {
                items.push(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(line)
                        .into_any_element(),
                );
            }
            items
        };
        let weak_open = weak.clone();
        let weak_see_all = weak.clone();
        let see_all_label = language::text(cx, "session.plan.see_all");
        let see_all: ChipHeaderAction = Box::new(
            move |_window: &mut Window, cx: &mut Context<PopoverState>| {
                // Header, right side: "See all →" opens Usage & stats and
                // closes the card (text only, no icon).
                let weak = weak_see_all.clone();
                ActionButton::new("plan-see-all")
                    .ghost()
                    .xsmall()
                    .label(see_all_label.clone())
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        let _ = weak.update(cx, |_, cx| {
                            cx.emit(crate::features::session::SessionEvent::OpenScreen(
                                gentle_core::commands::Screen::Usage,
                            ))
                        });
                    }))
                    .into_any_element()
            },
        );
        Some(
            chip_popover(
                ChipPopoverOptions::new("plan-limits", IconName::Gauge, color, label)
                    .title(title)
                    .action(see_all),
                body,
            )
            .on_open_change(move |open, _, cx| {
                if *open {
                    let _ = weak_open.update(cx, |this, cx| this.subscription_seed(cx));
                }
            }),
        )
    }

    /// Ask for the subscription usage outside the render pass, at most once
    /// per [`PLAN_SEED_EVERY`] while the chip has nothing to show.
    /// The providers the chip reads, and whether the Shell is too old to
    /// report them: on a Claude Code tab, the newest windows Claude Code
    /// reported with a turn of any tab of its profile; otherwise the
    /// session's subscription usage.
    pub(crate) fn plan_providers(&self, cx: &App) -> (Vec<RpcProviderUsage>, bool) {
        if self.claude() {
            let shared = self
                .claude_plan_profile
                .as_deref()
                .and_then(|profile| super::super::claude_plan::newest(profile, cx));
            return (
                shared
                    .or_else(|| self.claude_plan.clone())
                    .into_iter()
                    .collect(),
                false,
            );
        }
        let snapshot = self.subscription_snapshot(cx);
        (snapshot.providers, snapshot.legacy)
    }

    fn ask_plan_usage(&self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        if self
            .plan_seed_asked
            .get()
            .is_some_and(|last| now.duration_since(last) < PLAN_SEED_EVERY)
        {
            return;
        }
        self.plan_seed_asked.set(Some(now));
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| this.subscription_seed(cx));
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use pi_rpc::desktop_rpc::UsageWindow as RpcUsageWindow;
    use pi_rpc::desktop_rpc::{UsageLimit as RpcUsageLimit, UsageResetAt, UsageStatus};

    use super::{PlanStatus, RpcProviderUsage, plan_chip};
    use crate::features::session::view::live::RateLimit;

    const NOW: i64 = 1_762_400_000_000;

    /// The rows and the freshness line read in the interface language:
    /// Spanish here, from the app's own catalog.
    /// A window whose reset passed since its numbers came (they come with
    /// a reply, and none came since) has started over: it reads as reset,
    /// at 0%, and no longer sets the chip's percent; one still running
    /// keeps its clock.
    #[test]
    fn a_window_that_reset_since_its_numbers_came_reads_as_reset() {
        let catalog = gentle_core::locale::Catalog::builtin();
        let words = super::PlanWords::read(|key| catalog.text("es", key).to_string());
        let providers = [provider(
            "anthropic",
            UsageStatus::Ok,
            None,
            Some(NOW as f64 - 1_080_000.0),
            vec![limit(
                "Claude",
                vec![
                    window_with(
                        "5h",
                        72.0,
                        18_000.0,
                        UsageResetAt::At(NOW as f64 - 60_000.0),
                    ),
                    window_with(
                        "week",
                        90.0,
                        604_800.0,
                        UsageResetAt::At(NOW as f64 + 3_600_000.0),
                    ),
                ],
            )],
        )];
        let chip = plan_chip(
            &providers,
            false,
            false,
            &BTreeMap::new(),
            &["anthropic".into()],
            0,
            NOW,
        )
        .unwrap();
        assert_eq!(chip.percent, 90);
        let five = &chip.rows[0];
        assert_eq!(words.label(five), "Límite de 5 horas");
        assert_eq!(five.percent, 0);
        assert_eq!(
            words.reset(five),
            "ya se reinició: se actualiza con tu próximo mensaje"
        );
        assert_eq!(words.reset(&chip.rows[1]), "se reinicia a las 4:33 a.m.");

        // Above everything else's: a passed reset still yields to the rest.
        let providers = [provider(
            "anthropic",
            UsageStatus::Ok,
            None,
            Some(NOW as f64),
            vec![limit(
                "Claude",
                vec![
                    window_with("5h", 99.0, 18_000.0, UsageResetAt::At(NOW as f64 - 1.0)),
                    window_with("week", 10.0, 604_800.0, UsageResetAt::Null),
                ],
            )],
        )];
        let chip = plan_chip(
            &providers,
            false,
            false,
            &BTreeMap::new(),
            &["anthropic".into()],
            0,
            NOW,
        )
        .unwrap();
        assert_eq!(chip.percent, 10);
    }

    #[test]
    fn the_chip_s_rows_read_in_the_interface_language() {
        let catalog = gentle_core::locale::Catalog::builtin();
        let words = super::PlanWords::read(|key| catalog.text("es", key).to_string());
        // 1_762_668_000_000 is Sunday 06:00 UTC; NOW is a Thursday.
        let rows = [
            (
                window_with(
                    "5h",
                    75.0,
                    18_000.0,
                    UsageResetAt::At(NOW as f64 + 3_600_000.0),
                ),
                "Límite de 5 horas",
            ),
            (
                window_with(
                    "week",
                    45.0,
                    604_800.0,
                    UsageResetAt::At(1_762_668_000_000.0),
                ),
                "Semanal · todos los modelos",
            ),
            (
                window_with("Weekly · opus", 100.0, 0.0, UsageResetAt::Null),
                "Semanal · opus",
            ),
        ];
        let providers = [RpcProviderUsage {
            provider: "anthropic".into(),
            status: UsageStatus::Ok,
            fetched_at: Some(NOW as f64),
            plan: None,
            refresh: None,
            limits: vec![RpcUsageLimit {
                name: "Claude".into(),
                limit_reached: false,
                scope: None,
                windows: rows.iter().map(|(window, _)| window.clone()).collect(),
            }],
        }];
        let chip = plan_chip(
            &providers,
            false,
            false,
            &BTreeMap::new(),
            &["anthropic".into()],
            0,
            NOW,
        )
        .unwrap();
        let labels: Vec<String> = chip.rows.iter().map(|row| words.label(row)).collect();
        let mut expected: Vec<&str> = rows.iter().map(|(_, label)| *label).collect();
        expected.sort_by_key(|label| labels.iter().position(|l| l == label));
        assert_eq!(labels, expected);
        let resets: Vec<String> = chip.rows.iter().map(|row| words.reset(row)).collect();
        assert!(
            resets.contains(&"se reinicia a las 4:33 a.m.".to_string()),
            "{resets:?}"
        );
        assert!(
            resets.contains(&"se reinicia el dom 6:00 a.m.".to_string()),
            "{resets:?}"
        );
        assert!(
            resets.contains(&String::new()),
            "an unknown reset says nothing"
        );
        assert_eq!(
            words.status(chip.status_line.as_ref().unwrap()),
            "actualizado hace instantes"
        );
        assert_eq!(
            words.status(&super::PlanStatus::Updated(2)),
            "actualizado hace 2 min"
        );
    }

    /// A Claude Code tab's background command lists as a job, which the
    /// tab can stop (Claude Code's `stop_task`), and ends as Claude Code says.
    #[gpui::test]
    fn a_claude_background_command_lists_as_a_job_the_tab_can_stop(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let starts = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| cx.set_global(crate::features::session::InertTestBackend(starts)));
        let mut translator = gentle_core::claude_code::Translator::default();
        let started = translator.record(&serde_json::json!({"type": "system",
            "subtype": "task_started", "task_id": "b1", "task_type": "local_bash",
            "description": "npm run dev"}));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = crate::features::session::SessionView::new(
                std::env::temp_dir(),
                None,
                window,
                cx,
                false,
            );
            view.set_engine(pi_rpc::Engine::Claude);
            view
        });
        view.update_in(cx, |view, window, cx| {
            assert!(view.can_stop_jobs());
            for event in &started {
                view.handle_event(event, window, cx);
            }
            let tally = view.job_tally();
            assert_eq!((tally.running, tally.total), (1, 1));
            let rows = view.job_rows(cx);
            assert_eq!(rows[0].label(), "npm run dev");
            assert!(
                matches!(view.job_tail("b1"), crate::features::session::agents::JobTail::Unavailable),
                "no output file known yet"
            );
            // The `Bash` call's result names the output file: the row opens
            // on what it holds.
            let file = std::env::temp_dir().join(format!("polymate-job-{}.output", std::process::id()));
            std::fs::write(&file, "ready on :3000
").unwrap();
            let told = translator.record(&serde_json::json!({"type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": "in background"}]},
                "tool_use_result": {"backgroundTaskId": "b1", "outputPath": file}}));
            for event in told.iter().filter(|event| event["type"] == "job_update") {
                view.handle_event(event, window, cx);
            }
            view.toggle_job_output("b1", cx);
            match view.job_tail("b1") {
                crate::features::session::agents::JobTail::Open { output, .. } => {
                    assert_eq!(output, Some(("ready on :3000
".to_string(), false)));
                }
                _ => panic!("the output is open"),
            }
            view.toggle_job_output("b1", cx);
            assert!(matches!(
                view.job_tail("b1"),
                crate::features::session::agents::JobTail::Folded
            ));
            let _ = std::fs::remove_file(&file);
            let ended = translator.record(&serde_json::json!({"type": "system",
                "subtype": "task_notification", "task_id": "b1", "status": "completed"}));
            for event in &ended {
                view.handle_event(event, window, cx);
            }
            let tally = view.job_tally();
            assert_eq!((tally.running, tally.total), (0, 1));
        });
    }

    /// A Claude Code tab has no Desktop RPC: the windows Claude Code reports
    /// with each turn are what its plan-limits chip shows. A Gentle Shell
    /// tab ignores them and keeps asking its Shell.
    #[gpui::test]
    fn a_claude_tab_shows_the_windows_claude_code_reports(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let starts = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| cx.set_global(crate::features::session::InertTestBackend(starts)));
        let event = gentle_core::claude_code::Translator::default().record(&serde_json::json!({
            "type": "rate_limit_event",
            "rate_limit_info": {"unifiedWindows": {
                "five_hour": {"utilization": 0.75, "resetsAt": 1796797800, "status": "allowed"},
                "seven_day": {"utilization": 0.45, "resetsAt": 1796986800, "status": "allowed"},
            }},
        }));
        for (engine, shown) in [
            (pi_rpc::Engine::Claude, true),
            (pi_rpc::Engine::Gentle, false),
        ] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut view = crate::features::session::SessionView::new(
                    std::env::temp_dir(),
                    None,
                    window,
                    cx,
                    false,
                );
                view.set_engine(engine);
                view
            });
            view.update_in(cx, |view, window, cx| {
                view.handle_event(&event[0], window, cx);
                let (providers, legacy) = view.plan_providers(cx);
                assert!(!legacy);
                if !shown {
                    assert!(providers.is_empty(), "a Gentle Shell tab's Shell reports");
                    return;
                }
                let chip = plan_chip(
                    &providers,
                    legacy,
                    false,
                    &BTreeMap::new(),
                    &[gentle_core::claude_code::PROVIDER.to_string()],
                    0,
                    1_796_790_000_000,
                )
                .expect("the chip shows");
                let rows: Vec<(&str, i64)> = chip
                    .rows
                    .iter()
                    .map(|row| (row.label.as_str(), row.percent))
                    .collect();
                assert_eq!(rows, [("5-hour limit", 75), ("Weekly · all models", 45)]);
            });
        }
    }

    /// The windows belong to the profile's account: a turn in one Claude
    /// Code tab updates every tab of the same profile, not only its own.
    #[gpui::test]
    fn claude_tabs_of_a_profile_share_the_newest_windows(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let starts = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| cx.set_global(crate::features::session::InertTestBackend(starts)));
        let event = gentle_core::claude_code::Translator::default().record(&serde_json::json!({
            "type": "rate_limit_event",
            "rate_limit_info": {"unifiedWindows": {
                "five_hour": {"utilization": 0.25, "resetsAt": 1796797800, "status": "allowed"},
            }},
        }));
        let claude_tab = |window: &mut gpui::Window, cx: &mut gpui::Context<_>| {
            let mut view = crate::features::session::SessionView::new(
                std::env::temp_dir(),
                None,
                window,
                cx,
                false,
            );
            view.set_engine(pi_rpc::Engine::Claude);
            view
        };
        let (busy, cx) = cx.add_window_view(claude_tab);
        let idle = cx.update(|window, cx| gpui::AppContext::new(cx, |cx| claude_tab(window, cx)));
        idle.update_in(cx, |view, _, cx| {
            view.read_claude_plan_profile();
            assert!(view.plan_providers(cx).0.is_empty(), "no turn yet");
        });
        busy.update_in(cx, |view, window, cx| {
            view.handle_event(&event[0], window, cx)
        });
        idle.update_in(cx, |view, _, cx| {
            let (providers, _) = view.plan_providers(cx);
            let percents: Vec<f64> = providers
                .iter()
                .flat_map(|provider| &provider.limits)
                .flat_map(|limit| &limit.windows)
                .map(|window| window.used_percent)
                .collect();
            assert_eq!(percents, [25.0], "the other tab's turn shows here too");
        });
    }

    fn window(label: &str, percent: f64, reset_at: UsageResetAt) -> RpcUsageWindow {
        window_with(label, percent, 18_000.0, reset_at)
    }

    fn window_with(
        label: &str,
        percent: f64,
        window_seconds: f64,
        reset_at: UsageResetAt,
    ) -> RpcUsageWindow {
        RpcUsageWindow {
            label: label.into(),
            used_percent: percent,
            window_seconds,
            reset_at,
            used: None,
            budget: None,
        }
    }

    fn limit(name: &str, windows: Vec<RpcUsageWindow>) -> RpcUsageLimit {
        RpcUsageLimit {
            name: name.into(),
            limit_reached: false,
            scope: None,
            windows,
        }
    }

    fn provider(
        id: &str,
        status: UsageStatus,
        plan: Option<&str>,
        fetched_at: Option<f64>,
        limits: Vec<RpcUsageLimit>,
    ) -> RpcProviderUsage {
        RpcProviderUsage {
            provider: id.into(),
            status,
            fetched_at,
            plan: plan.map(str::to_string),
            refresh: None,
            limits,
        }
    }

    fn notices(windows: &[(&str, u32)]) -> BTreeMap<String, RateLimit> {
        windows
            .iter()
            .map(|(window, percent)| {
                (
                    (*window).to_string(),
                    RateLimit {
                        percent: *percent,
                        text: format!("{percent}% used ({window})"),
                    },
                )
            })
            .collect()
    }

    /// A session spending only from `provider`.
    fn scope(provider: &str) -> Vec<String> {
        vec![provider.to_string()]
    }

    #[test]
    fn a_mixed_profile_lists_every_provider_most_pressing_first() {
        let providers = vec![
            provider(
                "anthropic",
                UsageStatus::Ok,
                Some("max"),
                Some(NOW as f64),
                vec![limit(
                    "claude",
                    vec![
                        window("5h", 24.0, UsageResetAt::Null),
                        window_with("week", 5.0, 604_800.0, UsageResetAt::Null),
                    ],
                )],
            ),
            // Reported, but the profile never routes there.
            provider(
                "nan",
                UsageStatus::Ok,
                None,
                None,
                vec![limit("glm", vec![window("4h", 97.0, UsageResetAt::Null)])],
            ),
            provider(
                "opencode-go",
                UsageStatus::Stale,
                None,
                None,
                vec![limit(
                    "go",
                    vec![
                        window("5h", 4.0, UsageResetAt::Null),
                        window_with("week", 11.0, 604_800.0, UsageResetAt::Null),
                        window_with("month", 31.0, 2_592_000.0, UsageResetAt::Null),
                    ],
                )],
            ),
        ];
        let mixed = ["claude-bridge".to_string(), "opencode-go".to_string()];
        let chip = plan_chip(&providers, false, false, &BTreeMap::new(), &mixed, 0, NOW)
            .expect("chip shown");
        assert_eq!(chip.percent, 31, "the trigger shows the most pressing");
        assert!(chip.rows.is_empty() && chip.plan.is_none());
        let entries: Vec<_> = chip
            .providers
            .iter()
            .map(|p| {
                (
                    p.title.as_str(),
                    p.row.label.as_str(),
                    p.row.percent,
                    p.status_line.clone(),
                )
            })
            .collect();
        assert_eq!(
            entries,
            [
                ("OpenCode Go", "month", 31, PlanStatus::Stale),
                (
                    "Anthropic · Claude · max",
                    "5-hour limit",
                    24,
                    PlanStatus::Updated(0)
                ),
            ]
        );

        // The same profile while opencode-go has reported nothing: today's
        // single-provider chip, every Claude window.
        let chip = plan_chip(
            &providers[..2],
            false,
            false,
            &BTreeMap::new(),
            &mixed,
            0,
            NOW,
        )
        .expect("chip shown");
        assert!(chip.providers.is_empty());
        assert_eq!(chip.plan.as_deref(), Some("max"));
        assert_eq!(chip.rows.len(), 2);
        assert_eq!(chip.percent, 24);
    }

    #[test]
    fn the_current_model_provider_drives_the_chip() {
        // Claude windows, the model provider named `claude`.
        let providers = vec![provider(
            "claude",
            UsageStatus::Ok,
            Some("pro"),
            Some((NOW - 120_000) as f64),
            vec![limit(
                "prompts",
                vec![
                    window("5h", 42.0, UsageResetAt::Null),
                    window("week", 10.0, UsageResetAt::At(1_762_668_000_000.0)),
                ],
            )],
        )];
        let chip = plan_chip(
            &providers,
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .expect("chip shown");
        assert_eq!(chip.percent, 42, "the trigger shows the most-used window");
        assert_eq!(chip.plan.as_deref(), Some("pro"));
        assert_eq!(chip.rows.len(), 2, "most used first");
        assert_eq!(chip.rows[0].label, "5-hour limit");
        assert_eq!(chip.rows[0].reset, "");
        assert_eq!(chip.rows[1].label, "Weekly · all models");
        assert_eq!(chip.rows[1].percent, 10);
        assert_eq!(
            chip.rows[1].reset, "resets Sun 6:00 a.m.",
            "1_762_668_000_000 is Sunday 06:00 UTC"
        );
        assert_eq!(chip.status_line, Some(PlanStatus::Updated(2)));
        assert_eq!(chip.fallback_line, None);
    }

    #[test]
    fn aliases_match_across_provider_names() {
        let providers = vec![provider(
            "codex",
            UsageStatus::Ok,
            None,
            None,
            vec![limit("codex", vec![window("5h", 12.0, UsageResetAt::Null)])],
        )];
        for model_provider in ["codex", "openai-codex"] {
            let chip = plan_chip(
                &providers,
                false,
                false,
                &BTreeMap::new(),
                &scope(model_provider),
                0,
                NOW,
            );
            assert!(chip.is_some(), "{model_provider} matches the codex account");
        }
        // `anthropic` matches a provider the wire names `claude`.
        let claude = vec![provider(
            "claude",
            UsageStatus::Ok,
            None,
            None,
            vec![limit(
                "prompts",
                vec![window("week", 5.0, UsageResetAt::Null)],
            )],
        )];
        assert!(
            plan_chip(
                &claude,
                false,
                false,
                &BTreeMap::new(),
                &scope("anthropic"),
                0,
                NOW
            )
            .is_some()
        );
        // A provider the model doesn't belong to never drives the chip.
        assert!(
            plan_chip(
                &providers,
                false,
                false,
                &BTreeMap::new(),
                &scope("nan"),
                0,
                NOW
            )
            .is_none()
        );
        assert!(plan_chip(&providers, false, false, &BTreeMap::new(), &[], 0, NOW).is_none());
        // An unknown model provider has no subscription windows to match.
        assert!(
            plan_chip(
                &providers,
                false,
                false,
                &BTreeMap::new(),
                &scope("deepseek"),
                0,
                NOW
            )
            .is_none()
        );
    }

    #[test]
    fn statuses_and_stale_data_are_shown_honestly() {
        let windows = vec![limit(
            "prompts",
            vec![window("5h", 42.0, UsageResetAt::Null)],
        )];
        let stale = provider("claude", UsageStatus::Stale, None, None, windows.clone());
        let chip = plan_chip(
            &[stale],
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .unwrap();
        assert_eq!(chip.status_line, Some(PlanStatus::Stale));
        assert_eq!(chip.rows.len(), 1, "last good windows still show");

        let pending = provider("claude", UsageStatus::Pending, None, None, windows.clone());
        let chip = plan_chip(
            &[pending],
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .unwrap();
        assert_eq!(chip.status_line, Some(PlanStatus::Updating));

        let failed = provider("claude", UsageStatus::Failed, None, None, windows.clone());
        let chip = plan_chip(
            &[failed],
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .unwrap();
        assert_eq!(chip.status_line, Some(PlanStatus::Failed));

        // No windows reported at all: no chip, the notices decide.
        let empty = provider("claude", UsageStatus::Ok, None, None, Vec::new());
        assert!(
            plan_chip(
                &[empty],
                false,
                false,
                &BTreeMap::new(),
                &scope("claude"),
                0,
                NOW
            )
            .is_none()
        );
    }

    #[test]
    fn rows_read_shortest_first_while_the_trigger_keeps_the_most_used() {
        // The weekly window is the one about to bite, the 5-hour one, not.
        let providers = vec![provider(
            "claude",
            UsageStatus::Ok,
            None,
            None,
            vec![limit(
                "prompts",
                vec![
                    window_with("week", 90.0, 604_800.0, UsageResetAt::Null),
                    window_with("5h", 42.0, 18_000.0, UsageResetAt::Null),
                ],
            )],
        )];
        let chip = plan_chip(
            &providers,
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .expect("chip shown");
        assert_eq!(
            chip.percent, 90,
            "the trigger still shows the most-used window"
        );
        assert_eq!(
            chip.rows[0].label, "5-hour limit",
            "the 5-hour row comes first"
        );
        assert_eq!(chip.rows[0].percent, 42);
        assert_eq!(chip.rows[1].label, "Weekly · all models");
        assert_eq!(chip.rows[1].percent, 90);
    }

    #[test]
    fn legacy_notices_keep_the_chip_with_one_honest_line() {
        let notices = notices(&[("seven_day", 57), ("five_hour", 33)]);
        // An older Shell: the popover says what it needs instead of rows.
        let chip = plan_chip(&[], true, false, &notices, &scope("claude"), 0, NOW).unwrap();
        assert_eq!(chip.percent, 57, "the highest notice drives the label");
        assert!(chip.rows.is_empty(), "notices never become popover rows");
        assert_eq!(chip.status_line, None);
        assert_eq!(chip.fallback_line, Some(super::LEGACY_KEY));

        // A Shell that offers the methods but has not reported windows yet.
        let chip = plan_chip(&[], false, false, &notices, &scope("claude"), 0, NOW).unwrap();
        assert_eq!(chip.fallback_line, Some(super::NO_DATA_KEY));

        // Nothing reports plan usage at all: hidden.
        assert!(
            plan_chip(
                &[],
                false,
                false,
                &BTreeMap::new(),
                &scope("claude"),
                0,
                NOW
            )
            .is_none()
        );
    }

    #[test]
    fn the_legacy_limit_chips_hide_the_chip() {
        // The activity line already shows "7d 57%" and "5h 33%": the chip
        // would duplicate the only number a legacy snapshot has, so it hides.
        let notices = notices(&[("seven_day", 57), ("five_hour", 33)]);
        assert!(plan_chip(&[], true, true, &notices, &scope("claude"), 0, NOW).is_none());

        // With structured windows the chip stands on its own data, whatever
        // the legacy chips show.
        let providers = vec![provider(
            "claude",
            UsageStatus::Ok,
            None,
            None,
            vec![limit(
                "prompts",
                vec![window("5h", 42.0, UsageResetAt::Null)],
            )],
        )];
        let chip = plan_chip(&providers, false, true, &notices, &scope("claude"), 0, NOW)
            .expect("structured windows keep the chip");
        assert_eq!(chip.percent, 42);
        assert_eq!(chip.fallback_line, None);
    }
}
