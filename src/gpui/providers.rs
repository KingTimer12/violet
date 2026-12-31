//! Database providers: what is installed, what the catalogue offers, and
//! the dialog that manages them.

use higanbana_gpui::components::{
    Button, Component, ComponentSize, Dialog, DialogSize, IconButton, Spinner, Toast, ToastTone,
    Variant,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll;
use violet_app::Event;
use violet_core::ports::ProviderListing;
use violet_core::{DriverId, DriverInfo};

use super::motion::Moves;
use super::{Shell, error_toast, theme};
use crate::ui::providers::{Listing, format_size};

/// The icon of a driver.
pub fn driver_icon(id: &str) -> &'static str {
    let id = id.to_ascii_lowercase();
    if id.contains("postgres") {
        "postgresql"
    } else if id.contains("maria") {
        "mariadb"
    } else if id.contains("mysql") {
        "mysql"
    } else if id.contains("sqlite") {
        "sqlite"
    } else {
        "database"
    }
}

impl Shell {
    pub(super) fn load_providers(&mut self) {
        if !matches!(self.providers.listing, Listing::Loading) {
            self.providers.listing = Listing::Loading;
            self.services.backend.load_providers();
        }
    }

    pub(super) fn open_providers(&mut self) {
        self.providers.open = true;
        self.load_providers();
    }

    /// The drivers a connection can use: those installed, and those the
    /// catalogue offers, which install when it first connects.
    pub(super) fn drivers(&self) -> Vec<DriverInfo> {
        self.providers
            .choices(self.services.backend.registry().infos())
            .into_iter()
            .map(|choice| choice.info)
            .collect()
    }

    /// How the catalogue offers driver `id`.
    pub(super) fn offered(&self, id: &DriverId) -> Option<crate::ui::providers::DriverChoice> {
        self.providers
            .choices(self.services.backend.registry().infos())
            .into_iter()
            .find(|choice| choice.info.id == *id)
    }

    fn change_provider(&mut self, id: DriverId, install: bool) {
        self.providers.errors.remove(&id);
        self.providers.busy.insert(id.clone());
        if install {
            self.services.backend.install_provider(id);
        } else {
            self.services.backend.remove_provider(id);
        }
    }

    /// Takes the events about providers; gives back any other.
    pub(super) fn provider_event(&mut self, event: Event) -> Option<Event> {
        match event {
            Event::Providers(result) => {
                let waiting = std::mem::take(&mut self.providers.awaiting_new_connection);
                match result {
                    Ok(listings) => self.providers.listing = Listing::Ready(listings),
                    Err(error) => {
                        self.providers.listing = Listing::Failed(error.message.clone());
                        if waiting && self.drivers().is_empty() {
                            self.toasts.push(error_toast(
                                "Could not load the database providers",
                                error.message,
                            ));
                        }
                    }
                }
                // A form already open offers what is new too.
                if self.connection.open {
                    self.connection.set_drivers(self.drivers());
                }
                if waiting && !self.drivers().is_empty() {
                    self.new_connection();
                }
            }
            Event::ProviderInstalling { id } => {
                let name = self.providers.name(&id);
                self.toasts.push(
                    Toast::new(format!("Downloading the {name} provider…")).tone(ToastTone::Info),
                );
                self.providers.busy.insert(id);
            }
            Event::ProviderInstalled { id, result } => {
                self.providers.busy.remove(&id);
                match result {
                    Ok(info) => {
                        self.providers.errors.remove(&id);
                        self.toasts
                            .push_success(format!("{} provider installed", info.name));
                    }
                    // Connections report it too; the dialog keeps it.
                    Err(error) => {
                        self.providers.errors.insert(id, error.message);
                    }
                }
                self.load_providers();
            }
            Event::ProviderRemoved { id, result } => {
                self.providers.busy.remove(&id);
                match result {
                    Ok(()) => {
                        self.info(format!("{} provider removed", self.providers.name(&id)));
                        self.providers.errors.remove(&id);
                    }
                    Err(error) => {
                        self.providers.errors.insert(id, error.message);
                    }
                }
                self.load_providers();
            }
            other => return Some(other),
        }
        None
    }

    pub(super) fn providers_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("providers", self.providers.open)
            .size(DialogSize::Md)
            .on_open_change(|shell: &mut Self, open, cx| {
                shell.providers.open = open;
                cx.notify();
            });
        if !self.providers.open {
            return dialog.render(cx);
        }
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let body = match &self.providers.listing {
            Listing::Unknown | Listing::Loading => div()
                .gap(8.0)
                .items_center()
                .child(Spinner::new("providers-loading").size(14.0).render(cx))
                .child(text("Loading the catalogue…").text_color(muted)),
            Listing::Failed(message) => div().child(
                text(format!("The catalogue could not be loaded: {message}"))
                    .text_color(theme.destructive),
            ),
            Listing::Ready(listings) if listings.is_empty() => {
                div().child(text("The catalogue is empty.").text_color(muted))
            }
            Listing::Ready(listings) => {
                let rows: Vec<_> = listings
                    .iter()
                    .enumerate()
                    .map(|(index, listing)| self.provider_row(cx, index, listing))
                    .collect();
                scroll("providers-list")
                    .max_h(360.0)
                    .child(div().flex_col().gap(8.0).children(rows))
            }
        };
        let note = format!(
            "Providers run sandboxed: they can only reach the server of the connection using them. Installed in {}",
            self.services.providers_dir.display()
        );
        let refresh = Button::new("providers-refresh", "Check for updates")
            .variant(Variant::Ghost)
            .icon(icon("refresh-cw"))
            .disabled(matches!(self.providers.listing, Listing::Loading))
            .on_click(|shell: &mut Self, _, cx| {
                shell.load_providers();
                cx.notify();
            })
            .render(cx);
        let done = Button::new("providers-done", "Done")
            .on_click(|shell: &mut Self, _, cx| {
                shell.providers.open = false;
                cx.notify();
            })
            .render(cx);
        dialog
            .title("Database providers")
            .description("Downloaded when a connection first needs one")
            .child(
                div()
                    .flex_col()
                    .gap(12.0)
                    .child(body)
                    .child(text(note).text_size(11.5).text_color(theme::dim(&theme))),
            )
            .footer(div().gap(8.0).child(refresh).child(done))
            .render(cx)
    }

    fn provider_row(
        &self,
        cx: &mut RenderCx<'_, Self>,
        index: usize,
        listing: &ProviderListing,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let id = listing.info.id.clone();
        let version = match &listing.installed {
            Some(installed) if listing.outdated() => format!("{installed} → {}", listing.version),
            Some(installed) => installed.clone(),
            None => listing.version.clone(),
        };
        let mut about = div().flex_1().min_w(0.0).flex_col().gap(3.0).child(
            div()
                .gap(8.0)
                .items_center()
                .child(text(listing.info.name.clone()).font_weight(600))
                .child(text(version).text_color(theme::dim(&theme))),
        );
        if !listing.description.is_empty() {
            about =
                about.child(text(listing.description.clone()).text_color(theme.muted_foreground));
        }
        if let Some(error) = self.providers.errors.get(&id) {
            about = about.child(text(error.clone()).text_color(theme.destructive));
        }
        let mut row = div()
            .p(12.0)
            .gap(12.0)
            .items_center()
            .rounded(theme.radius_lg)
            .border(1.0, theme.border)
            .bg(theme.card)
            .child(
                div()
                    .size(38.0)
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(9.0)
                    .bg(theme.link.alpha(0.12))
                    .text_color(theme.link)
                    .child(icon(driver_icon(id.as_str())).size(20.0)),
            )
            .child(about)
            .rise(("provider-row", index), index);
        if self.providers.busy.contains(&id) {
            return row.child(Spinner::new(("provider-busy", index)).size(16.0).render(cx));
        }
        let install = |label: String| {
            let id = id.clone();
            Button::new(("provider-install", index), label)
                .variant(Variant::Secondary)
                .size(ComponentSize::Sm)
                .icon(icon("download"))
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.change_provider(id.clone(), true);
                    cx.notify();
                })
        };
        if listing.installed.is_none() {
            return row
                .child(install(format!("Install · {}", format_size(listing.size))).render(cx));
        }
        if listing.outdated() {
            row = row.child(install("Update".to_owned()).render(cx));
        } else {
            row = row.child(
                div()
                    .gap(5.0)
                    .items_center()
                    .flex_shrink_0()
                    .text_color(theme.success)
                    .child(icon("check").size(14.0))
                    .child(text("Installed")),
            );
        }
        row.child(
            self.tipped_at(
                IconButton::new(("provider-remove", index), "trash-2")
                    .size(ComponentSize::Sm)
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.change_provider(id.clone(), false);
                        cx.notify();
                    }),
                ("provider-remove", index),
                "Remove",
            )
            .render(cx),
        )
    }
}
