//! The window's frame: the bar at the top, the status bar, the welcome page
//! and an editor's connection picker.

use std::time::Instant;

use higanbana_gpui::components::{
    Button, Component, ComponentSize, DropdownMenu, IconButton, Input, Kbd, MenuItem, Popover,
    PopoverAnchor, Variant, MAC_BUTTONS_WIDTH,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll;
use violet_core::ConnectionId;

use super::providers::driver_icon;
use super::{Link, Outcome, Shell, Tab, error_toast, keys, theme};
use crate::metrics::Metrics;
use crate::settings::ThemeChoice;
use crate::ui::shortcuts::Command;
use crate::ui::workspace::{format_duration, thousands};
use crate::update::{Status, Updates};

/// What the window's frame keeps.
#[derive(Default)]
pub struct Chrome {
    /// An editor's connection picker, and the round trip's card.
    pub picker: higanbana_gpui::components::MenuState,
    pub health: higanbana_gpui::components::PopoverState,
    /// A connection string typed on the welcome page.
    pub uri: TextInputState,
}

fn logo(theme: &higanbana_gpui::Theme, size: f32) -> Element<Shell> {
    div()
        .size(size)
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(size * 0.28)
        .bg(theme.primary)
        .text_color(theme.primary_foreground)
        .child(icon("logo").size(size * 0.6))
}

impl Shell {
    // ---- the bar at the top -------------------------------------------

    pub(super) fn title_bar(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let theme = cx.theme().clone();
        let dim = theme::dim(&theme);
        let sidebar = self.top_button(
            cx,
            ("toggle-sidebar", "panel-left", "Toggle sidebar"),
            |shell, cx| shell.command(Command::ToggleSidebar, cx),
        );
        let mut bar = div()
            .h(44.0)
            .px(12.0)
            .gap(8.0)
            .items_center()
            .flex_shrink_0()
            .bg(theme.title_bar);
        if cfg!(target_os = "macos") {
            // The window's own buttons sit at its start, but in full screen.
            bar = bar.window_drag();
            if !cx.window_state().fullscreen {
                bar = bar.pl(MAC_BUTTONS_WIDTH);
            }
        }
        bar = bar
            .child(sidebar)
            .child(logo(&theme, 22.0))
            .child(text("Violet").text_size(14.5).font_weight(700))
            .child(text("/").text_color(dim))
            .child(self.project_menu(cx));
        if let Some(tab) = self.tabs.get(self.active) {
            // A tab named after its connection already says it.
            let title = match tab.connection.map(|id| self.name(id)) {
                Some(name) if !tab.title.starts_with(&name) => format!("{name} · {}", tab.title),
                _ => tab.title.clone(),
            };
            bar = bar.child(text("/").text_color(dim)).child(
                text(title)
                    .text_color(theme.muted_foreground)
                    .line_clamp(1),
            );
        }
        let (name, tip) = match self.settings.theme {
            ThemeChoice::System => ("monitor", "Theme: system"),
            ThemeChoice::Light => ("sun", "Theme: light"),
            ThemeChoice::Dark => ("moon", "Theme: dark"),
        };
        let new = Button::new("title-connection", "Connection")
            .size(ComponentSize::Sm)
            .icon(icon("plus"))
            .on_click(|shell: &mut Self, _, cx| {
                shell.new_connection();
                cx.notify();
            })
            .render(cx);
        bar.child(div().flex_1())
            .children(self.update_badge(cx))
            .child(self.top_button(cx, ("theme", name, tip), Self::next_theme))
            .child(self.top_button(
                cx,
                ("shortcuts", "keyboard", "Keyboard shortcuts"),
                |shell, _| shell.open_keys(),
            ))
            .child(self.top_button(
                cx,
                ("providers-open", "package", "Database providers"),
                |shell, _| shell.open_providers(),
            ))
            .child(self.top_button(
                cx,
                (
                    "toggle-agent",
                    "bot",
                    format!("Agent ({})", keys::hint(Command::ToggleAgent)),
                ),
                Self::toggle_agent,
            ))
            .child(self.top_button(
                cx,
                ("title-editor", "terminal", "New SQL editor"),
                |shell, _| {
                    shell.open_tab(shell.front_connection(), "");
                },
            ))
            .child(new)
    }

    fn top_button(
        &self,
        cx: &mut RenderCx<'_, Self>,
        (key, name, tip): (&'static str, &'static str, impl Into<String>),
        act: impl Fn(&mut Self, &mut EventCx) + 'static,
    ) -> Element<Self> {
        let button = IconButton::new(key, name)
            .size(ComponentSize::Sm)
            .on_click(move |shell: &mut Self, _, cx| {
                act(shell, cx);
                cx.notify();
            });
        self.tipped(button, key, tip).render(cx)
    }

    /// The system's theme, then light, then dark.
    pub(super) fn next_theme(&mut self, cx: &mut EventCx) {
        self.settings.theme = match self.settings.theme {
            ThemeChoice::System => ThemeChoice::Light,
            ThemeChoice::Light => ThemeChoice::Dark,
            ThemeChoice::Dark => ThemeChoice::System,
        };
        match self.settings.theme {
            ThemeChoice::System => cx.set_system_theme(theme::light(), theme::dark()),
            choice => cx.set_theme(theme::for_choice(choice)),
        }
        self.save_settings();
    }

    // ---- updates ------------------------------------------------------

    /// Whether an update waits for Violet to quit.
    pub(super) fn updating(&self) -> bool {
        self.services
            .updates
            .as_ref()
            .is_some_and(Updates::should_quit)
    }

    fn restart_to_update(&mut self) {
        let Some(updates) = &self.services.updates else {
            return;
        };
        // The window closes once the helper has the update (see `drain`).
        if let Err(error) = updates.restart() {
            self.toasts.push(error_toast(
                "The update could not start",
                format!("{error:#}"),
            ));
        }
    }

    /// A new version: downloading, ready to install on restart, or to be
    /// downloaded by hand.
    fn update_badge(&self, cx: &mut RenderCx<'_, Self>) -> Option<Element<Self>> {
        let theme = cx.theme().clone();
        let note = |label: String| {
            text(label)
                .text_size(12.0)
                .text_color(theme.muted_foreground)
        };
        let button = |label: String, name: &'static str| {
            Button::new("update", label)
                .variant(Variant::Secondary)
                .size(ComponentSize::Sm)
                .icon(icon(name))
        };
        Some(match self.services.updates.as_ref()?.status() {
            Status::Idle => return None,
            Status::Downloading { version, percent } => {
                note(format!("Downloading Violet {version}… {percent}%"))
            }
            Status::Installing { version } => note(format!("Installing Violet {version}…")),
            Status::Ready { version } => {
                let restart = button("Restart to update".to_owned(), "download")
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.restart_to_update();
                        cx.notify();
                    })
                    .render(cx);
                let tip = format!("Violet {version} is downloaded and verified");
                self.tip(cx, "update-tip", tip, restart)
            }
            Status::Manual {
                version,
                url,
                reason,
            } => {
                let tip = format!("{reason} Click to open the release page.");
                let open = button(format!("Violet {version} available"), "download")
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.info(reason.clone());
                        cx.open_url(&url);
                        cx.notify();
                    })
                    .render(cx);
                self.tip(cx, "update-tip", tip, open)
            }
            Status::Failed {
                version,
                url,
                error,
            } => {
                let retry = button("Update failed: try again".to_owned(), "refresh-cw")
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.toasts.push(error_toast(
                            format!("Violet {version} could not be installed"),
                            error.clone(),
                        ));
                        if let Some(updates) = &shell.services.updates {
                            updates.retry();
                        }
                        cx.notify();
                    })
                    .render(cx);
                let page = IconButton::new("update-page", "arrow-up-right")
                    .size(ComponentSize::Sm)
                    .on_click(move |_: &mut Self, _, cx| cx.open_url(&url));
                let page = self
                    .tipped(page, "update-page", "Open the release page")
                    .render(cx);
                div().gap(2.0).items_center().child(retry).child(page)
            }
        })
    }

    // ---- an editor's connection ---------------------------------------

    /// Moves an editor to connection `id`, connecting it if need be.
    pub(super) fn set_tab_connection(&mut self, tab: u64, id: ConnectionId) {
        if self.keeps_edits(tab) {
            return;
        }
        if let Some(tab) = self.tab_mut(tab) {
            tab.connection = Some(id);
        }
        self.selected = Some(id);
        self.connect(id);
    }

    pub(super) fn connection_picker(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let tab_id = tab.id;
        let current = tab.connection.or(self.selected);
        let all = crate::ui::connections(&self.services.profiles, &self.explorer);
        let mut items: Vec<MenuItem<Self>> = all
            .iter()
            .map(|profile| {
                let id = profile.id;
                let dot = if self.link(id).is_online() { "●" } else { "○" };
                MenuItem::radio(
                    format!("{dot}  {}", profile.display_name()),
                    current == Some(id),
                    move |shell: &mut Self, _| shell.set_tab_connection(tab_id, id),
                )
            })
            .collect();
        if items.is_empty() {
            items.push(MenuItem::action("No connections", |_: &mut Self, _| {}).disabled(true));
        }
        let trigger = div()
            .h(30.0)
            .px(10.0)
            .gap(6.0)
            .items_center()
            .rounded(theme.radius)
            .border(1.0, theme.border)
            .child(icon("database").size(14.0))
            .child(
                text(current.map_or_else(|| "Choose…".to_owned(), |id| self.name(id)))
                    .line_clamp(1),
            )
            .child(icon("chevron-down").size(12.0));
        let trigger = if tab.running.is_some() {
            return trigger.opacity(0.5).disabled(true);
        } else {
            trigger
        };
        DropdownMenu::new(
            "tab-connection",
            &self.chrome.picker,
            |shell: &mut Self| &mut shell.chrome.picker,
            trigger,
        )
        .items(items)
        .max_height(360.0)
        .render(cx)
    }

    // ---- the status bar -----------------------------------------------

    pub(super) fn status_bar(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let theme = cx.theme().clone();
        let dim = theme::dim(&theme);
        let bar = div()
            .h(26.0)
            .px(12.0)
            .gap(6.0)
            .items_center()
            .flex_shrink_0()
            .text_size(11.5)
            .text_color(dim)
            .bg(theme.sidebar);
        let tab = self.tabs.get(self.active);
        let bar = match tab.and_then(|tab| tab.connection) {
            Some(id) => bar.children(self.status_of(cx, id)),
            None => bar.child(text("No connection selected")),
        };
        let mut bar = bar.child(div().flex_1());
        if let Some(tab) = tab
            && let Some((elapsed, _)) = tab.measured
        {
            let rows: usize = tab
                .results
                .iter()
                .flatten()
                .chain(&tab.outcome)
                .map(|outcome| match outcome {
                    Outcome::Rows(grid) => grid.set().rows.len(),
                    _ => 0,
                })
                .sum();
            bar = bar.child(
                text(format!(
                    "{} rows · {}",
                    thousands(rows),
                    format_duration(elapsed)
                ))
                .text_color(theme.muted_foreground),
            );
        }
        bar.child(text(format!("Violet {}", env!("CARGO_PKG_VERSION"))))
    }

    /// How connection `id` is: its state, round trip and transaction.
    fn status_of(&self, cx: &mut RenderCx<'_, Self>, id: ConnectionId) -> Vec<Element<Self>> {
        let theme = cx.theme().clone();
        let dim = theme::dim(&theme);
        let link = self.link(id);
        let online = link.is_online();
        let metrics = self.explorer.metrics.get(&id);
        let stuck = online && metrics.is_some_and(Metrics::not_answering);
        let (color, state) = match link {
            Link::Online(server) => (
                if stuck { theme.warning } else { theme.success },
                format!("{} · {}", server.version, server.database),
            ),
            Link::Connecting => (theme.warning, "Connecting…".to_owned()),
            Link::Failed(_) => (theme.destructive, "Connection failed".to_owned()),
            Link::Offline => (dim, "Disconnected".to_owned()),
        };
        let mut parts = vec![
            div().size(7.0).rounded_full().flex_shrink_0().bg(color),
            text(self.name(id))
                .text_color(theme.muted_foreground)
                .whitespace_nowrap(),
            text(state).line_clamp(1),
        ];
        if let Some(metrics) = metrics.filter(|_| online) {
            let (label, level) = match metrics.latency.last() {
                _ if stuck => ("Not answering".to_owned(), theme.warning),
                Some(rtt) => (
                    format!("{} ms", rtt.as_millis().max(1)),
                    match rtt.as_millis() {
                        0..=99 => dim,
                        100..=299 => theme.warning,
                        _ => theme.destructive,
                    },
                ),
                None => ("…".to_owned(), dim),
            };
            let sessions = 1 + self
                .explorer
                .opened_under(id)
                .into_iter()
                .filter(|id| self.link(*id).is_online())
                .count();
            let card = crate::ui::chrome::health_card(metrics, sessions);
            parts.push(
                Popover::new(
                    "round-trip",
                    &self.chrome.health,
                    |shell: &mut Self| &mut shell.chrome.health,
                    text(format!("· {label}"))
                        .text_color(level)
                        .whitespace_nowrap(),
                )
                .anchor(PopoverAnchor::BottomLeft)
                .hover(super::CARD_DELAY)
                .w(420.0)
                .content(move |_| {
                    let lines = card.lines().map(|line| text(line.to_owned()));
                    div().flex_col().gap(4.0).children(lines)
                })
                .render(cx),
            );
        }
        let transaction = self.explorer.transaction(id);
        if transaction.open {
            let label = match transaction.writes {
                0 => "· Transaction open".to_owned(),
                1 => "· Transaction open, 1 change not committed".to_owned(),
                n => format!("· Transaction open, {n} changes not committed"),
            };
            parts.push(text(label).text_color(theme.warning).whitespace_nowrap());
        } else if transaction.manual {
            parts.push(text("· Manual commit").whitespace_nowrap());
        }
        parts
    }

    // ---- the welcome page ---------------------------------------------

    /// Opens the form filled in from the connection string typed.
    pub(super) fn open_uri(&mut self) {
        let parsed = match violet_core::uri::parse(self.chrome.uri.text()) {
            Ok(parsed) => parsed,
            Err(message) => {
                self.toasts.push(error_toast(
                    "Not a connection string Violet reads",
                    message,
                ));
                return;
            }
        };
        self.chrome.uri.clear();
        let driver = parsed.driver.to_owned();
        if !self.connection_from(parsed) {
            self.toasts.push(error_toast(
                "No provider for that database",
                format!(
                    "The {driver} provider is not on offer yet; open the providers dialog to refresh the catalogue."
                ),
            ));
        }
    }

    /// Shown when no tab is open.
    pub(super) fn welcome(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let theme = cx.theme().clone();
        let dim = theme::dim(&theme);
        let caption = |label: &'static str| {
            text(label)
                .text_size(11.0)
                .font_weight(600)
                .text_color(dim)
        };
        let new = Button::new("welcome-new", "New connection")
            .icon(icon("plus"))
            .on_click(|shell: &mut Self, _, cx| {
                shell.new_connection();
                cx.notify();
            })
            .render(cx);
        let editor = Button::new("welcome-editor", "Open SQL editor")
            .variant(Variant::Secondary)
            .icon(icon("terminal"))
            .on_click(|shell: &mut Self, _, cx| {
                shell.open_tab(shell.selected, "");
                cx.notify();
            })
            .render(cx);
        let uri = Input::new("welcome-uri", &self.chrome.uri, |shell: &mut Self| {
            &mut shell.chrome.uri
        })
        .placeholder("…or paste a connection string: redis://, postgres://")
        .on_change(|_: &mut Self, _, cx| cx.notify())
        .on_submit(|shell: &mut Self, _, cx| {
            shell.open_uri();
            cx.notify();
        });
        // From the user on, it may hold a password.
        let uri = if self.chrome.uri.text().contains('@') {
            uri.password()
        } else {
            uri
        }
        .render(cx);
        let open = Button::new("welcome-open", "Open")
            .variant(Variant::Secondary)
            .icon(icon("link"))
            .disabled(self.chrome.uri.text().trim().is_empty())
            .on_click(|shell: &mut Self, _, cx| {
                shell.open_uri();
                cx.notify();
            })
            .render(cx);
        let mut page = div()
            .w_full()
            .flex_col()
            .items_center()
            .py(72.0)
            .gap(14.0)
            .child(logo(&theme, 64.0))
            .child(text("Violet").text_size(30.0).font_weight(700))
            .child(
                text("A fast, modern client for every database.")
                    .text_size(15.0)
                    .text_color(theme.muted_foreground),
            )
            .child(div().pt(8.0).gap(10.0).child(new).child(editor))
            .child(
                div()
                    .w(450.0)
                    .gap(8.0)
                    .items_center()
                    .child(div().flex_1().child(uri))
                    .child(open),
            );
        let profiles = self.services.profiles.all();
        if !profiles.is_empty() {
            let cards: Vec<_> = profiles
                .iter()
                .take(6)
                .enumerate()
                .map(|(index, profile)| self.connection_card(&theme, index, profile))
                .collect();
            page = page.child(
                div()
                    .w(560.0)
                    .pt(22.0)
                    .flex_col()
                    .gap(8.0)
                    .child(caption("CONNECTIONS"))
                    .children(cards),
            );
        }
        let keys: Vec<_> = [
            ("Run statement under cursor", Command::RunStatement),
            ("Run whole script", Command::RunScript),
            ("Cancel running query", Command::Cancel),
            ("Explain the statement", Command::Explain),
            ("Query history", Command::History),
            ("New SQL editor", Command::NewEditor),
            ("New connection", Command::NewConnection),
            ("Close tab", Command::CloseTab),
            ("Toggle sidebar", Command::ToggleSidebar),
        ]
        .into_iter()
        .filter_map(|(label, command)| Some((label, keys::keystroke(command)?)))
        .map(|(label, stroke)| {
            div()
                .items_center()
                .child(
                    text(label)
                        .w(240.0)
                        .text_color(theme.muted_foreground),
                )
                .child(Kbd::keystroke(&stroke).render(cx))
        })
        .collect();
        page = page.child(
            div()
                .w(560.0)
                .pt(22.0)
                .flex_col()
                .gap(8.0)
                .child(caption("SHORTCUTS"))
                .children(keys),
        );
        div()
            .flex_1()
            .min_h(0.0)
            .flex_col()
            .child(scroll("welcome").size_full().child(page))
    }

    fn connection_card(
        &self,
        theme: &higanbana_gpui::Theme,
        index: usize,
        profile: &violet_core::ConnectionProfile,
    ) -> Element<Self> {
        let id = profile.id;
        let tag = profile.color.map_or(theme.primary, |[r, g, b]| {
            higanbana_gpui::rgb(u32::from_be_bytes([0, r, g, b]))
        });
        let detail = if profile.is_file() {
            profile.host.clone()
        } else {
            format!(
                "{}@{}:{}/{}",
                profile.username, profile.host, profile.port, profile.database
            )
        };
        let (label, color) = match self.link(id) {
            Link::Online(_) => ("Connected", theme.success),
            Link::Connecting => ("Connecting…", theme.warning),
            Link::Failed(_) => ("Failed", theme.destructive),
            Link::Offline => ("Open", theme.muted_foreground),
        };
        let hover = theme.list_hover;
        div()
            .id(("welcome-connection", index))
            .h(52.0)
            .px(12.0)
            .gap(12.0)
            .items_center()
            .rounded(10.0)
            .border(1.0, theme.border)
            .bg(theme.card)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(move |shell: &mut Self, _, cx| {
                shell.selected = Some(id);
                shell.connect(id);
                shell.open_tab(Some(id), "");
                cx.notify();
            })
            .child(
                div()
                    .size(32.0)
                    .items_center()
                    .justify_center()
                    .rounded(8.0)
                    .bg(tag.alpha(0.16))
                    .text_color(tag)
                    .child(icon(driver_icon(profile.driver.as_str())).size(16.0)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(0.0)
                    .flex_col()
                    .gap(2.0)
                    .child(text(profile.display_name()).font_weight(600).line_clamp(1))
                    .child(
                        text(detail)
                            .font_family(CODE_FONT)
                            .text_size(11.5)
                            .text_color(theme::dim(theme))
                            .line_clamp(1),
                    ),
            )
            .child(text(label).text_color(color).whitespace_nowrap())
    }

    /// Lets the update helper keep the version that is running, once its
    /// window is up.
    pub(super) fn confirm_update(&mut self) {
        if let Some(receipt) = self.services.update_receipt.take() {
            crate::update::acknowledge(receipt);
        }
    }
}

/// Now, for a frame that shows a run's rows for the first time.
pub fn drawn(tab: &mut Tab) {
    if let Some(at) = tab.received.take() {
        tab.render = Some(Instant::now().saturating_duration_since(at));
    }
}
