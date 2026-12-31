//! Timing a connection's round trips, to split a run's time with and to
//! tell when a connection stops answering.

use std::time::{Duration, Instant};

use higanbana_gpui::components::{Component, Popover, PopoverAnchor};
use higanbana_gpui::prelude::*;
use violet_core::{ConnectionId, DbError, ErrorKind, QueryOutput, Result};

use super::run::REREAD;
use super::{Link, Shell, Tab, error_toast, theme};
use crate::timing::{Breakdown, Part};
use crate::ui::workspace::format_duration;

/// A ping older than this is measured again.
const STALE: Duration = Duration::from_secs(30);

/// How often the idle connections are looked at.
const TICK: Duration = Duration::from_secs(5);

impl Shell {
    /// Times a round trip to `connection`.
    pub(super) fn ping(&mut self, connection: ConnectionId) {
        if self.ping_requests.values().any(|id| *id == connection) {
            return;
        }
        let statement = crate::lang::ping(self.language(connection));
        let request = self
            .services
            .backend
            .execute(connection, statement.to_owned(), REREAD);
        self.ping_requests.insert(request, connection);
    }

    fn ping_if_stale(&mut self, connection: ConnectionId) {
        let stale = self
            .explorer
            .metrics
            .get(&connection)
            .is_none_or(|metrics| metrics.latency.stale(Instant::now(), STALE));
        if stale && self.services.backend.is_connected(connection) {
            self.ping(connection);
        }
    }

    /// Keeps a timer going while a connection is open; every frame calls it.
    pub(super) fn watch_pings(&mut self, cx: &mut RenderCx<'_, Self>) {
        let online = self
            .explorer
            .links
            .values()
            .any(|link| matches!(link, Link::Online(_)));
        if !online || self.ping_waiting {
            return;
        }
        self.ping_waiting = true;
        cx.defer(|_, cx| {
            cx.spawn_timer(TICK, |shell: &mut Self, cx| {
                shell.ping_waiting = false;
                shell.ping_idle();
                cx.notify();
            });
        });
    }

    /// Pings the idle connections whose last ping is old, so a dropped one
    /// shows before the next query finds it.
    fn ping_idle(&mut self) {
        let idle: Vec<ConnectionId> = self
            .explorer
            .links
            .iter()
            .filter(|(_, link)| matches!(link, Link::Online(_)))
            .map(|(id, _)| *id)
            .filter(|id| {
                !self
                    .tabs
                    .iter()
                    .any(|tab| tab.connection == Some(*id) && tab.running.is_some())
            })
            .collect();
        for id in idle {
            self.ping_if_stale(id);
        }
    }

    /// A ping answered, or did not.
    pub(super) fn pinged(&mut self, connection: ConnectionId, result: &Result<QueryOutput>) {
        let metrics = self.explorer.metrics.entry(connection).or_default();
        match result {
            Ok(output) => metrics.ping_answered(output.elapsed, Instant::now()),
            Err(error) => {
                metrics.ping_failed();
                if self.lost(connection, error) {
                    let name = self.name(connection);
                    self.toasts.push(error_toast(
                        format!("Lost the connection to {name}"),
                        error.message.clone(),
                    ));
                }
            }
        }
    }

    /// Marks `connection` closed when `error` says its session is gone;
    /// returns whether it was open until now.
    pub(super) fn lost(&mut self, connection: ConnectionId, error: &DbError) -> bool {
        let gone = matches!(error.kind, ErrorKind::Connection | ErrorKind::NotConnected)
            && !self.services.backend.is_connected(connection)
            && self.link(connection).is_online();
        if gone {
            self.explorer
                .metrics
                .entry(connection)
                .or_default()
                .dropped();
            self.explorer.links.insert(connection, Link::Offline);
            self.explorer.transactions.remove(&connection);
            self.explorer.forget(connection);
            self.rebuild_tree();
        }
        gone
    }

    /// Notes the round trip a run just finished is measured against.
    pub(super) fn time_run(&mut self, tab_id: u64) {
        let connection = self.tab(tab_id).and_then(|tab| tab.connection);
        let rtt = connection
            .and_then(|id| self.explorer.metrics.get(&id))
            .and_then(|metrics| metrics.latency.last());
        if let Some(tab) = self.tab_mut(tab_id) {
            tab.rtt = rtt;
            tab.runs += 1;
            tab.received = Some(Instant::now());
            tab.render = None;
        }
        if let Some(id) = connection {
            self.ping_if_stale(id);
        }
    }

    /// How long the active tab's last run took; the mouse resting on it
    /// shows where the time went.
    pub(super) fn run_time(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
        elapsed: Duration,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let server = tab
            .plan
            .as_ref()
            .filter(|plan| plan.analyzed())
            .map(|plan| plan.planning_ms.unwrap_or(0.0) + plan.execution_ms.unwrap_or(0.0))
            .filter(|ms| *ms > 0.0)
            .map(|ms| Duration::from_secs_f64(ms / 1000.0));
        let breakdown = Breakdown::new(elapsed, tab.rtt, server, tab.render);
        let trigger = text(format_duration(elapsed)).text_color(theme::dim(&theme));
        Popover::new(
            "run-time",
            &self.timing,
            |shell: &mut Self| &mut shell.timing,
            trigger,
        )
        .anchor(PopoverAnchor::TopRight)
        .hover(super::CARD_DELAY)
        .w(330.0)
        .content(move |_| timing_card(&breakdown, &theme))
        .render(cx)
    }
}

/// A run's time split by where it went, each part with its share.
fn timing_card(breakdown: &Breakdown, theme: &higanbana_gpui::Theme) -> Element<Shell> {
    let felt = breakdown.felt().as_secs_f64().max(f64::EPSILON);
    let mut card = div()
        .flex_col()
        .gap(8.0)
        .child(text(format!("Where {} went", format_duration(breakdown.felt()))).font_weight(600));
    for (part, took) in &breakdown.parts {
        let share = (took.as_secs_f64() / felt) as f32;
        let color = if breakdown.slowest() == Some(*part) {
            theme.warning
        } else {
            theme.primary
        };
        card = card.child(
            div()
                .flex_col()
                .gap(2.0)
                .child(
                    div()
                        .gap(8.0)
                        .items_center()
                        .child(
                            text(part.label())
                                .w(96.0)
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .w(120.0)
                                .h(6.0)
                                .rounded(3.0)
                                .bg(theme.secondary)
                                .child(div().w(120.0 * share).h(6.0).rounded(3.0).bg(color)),
                        )
                        .child(text(format_duration(*took))),
                )
                .child(
                    text(part.hint())
                        .text_size(11.0)
                        .text_color(theme::dim(theme)),
                ),
        );
    }
    if breakdown
        .parts
        .iter()
        .all(|(part, _)| *part != Part::Network)
    {
        card = card.child(text("No round trip measured yet").text_color(theme::dim(theme)));
    }
    card
}
