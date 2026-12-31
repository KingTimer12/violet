//! Database providers: what is installed, what the catalogue offers, and
//! the dialog that manages them.

use std::collections::{HashMap, HashSet};

use violet_core::ports::ProviderListing;
use violet_core::{DriverId, DriverInfo};

/// The catalogue, as last fetched.
#[derive(Debug, Default)]
pub enum Listing {
    #[default]
    Unknown,
    Loading,
    Ready(Vec<ProviderListing>),
    Failed(String),
}

/// What the interface knows about providers.
#[derive(Debug, Default)]
pub struct Providers {
    pub listing: Listing,
    /// Being installed, updated or removed.
    pub busy: HashSet<DriverId>,
    /// The last failure per provider, shown in the dialog.
    pub errors: HashMap<DriverId, String>,
    /// The dialog is open.
    pub open: bool,
    /// "New connection" waits for the catalogue to offer a driver.
    pub awaiting_new_connection: bool,
}

/// A database the connection form can offer.
#[derive(Clone, Debug)]
pub struct DriverChoice {
    pub info: DriverInfo,
    pub installed: bool,
    /// Download size, when not installed.
    pub size: u64,
    pub installing: bool,
}

impl Providers {
    /// Installed drivers first-hand, then whatever else the catalogue
    /// offers, by name.
    pub fn choices(&self, installed: Vec<DriverInfo>) -> Vec<DriverChoice> {
        let mut choices: Vec<DriverChoice> = installed
            .into_iter()
            .map(|info| DriverChoice {
                installing: self.busy.contains(&info.id),
                info,
                installed: true,
                size: 0,
            })
            .collect();
        if let Listing::Ready(listings) = &self.listing {
            for listing in listings {
                if !choices.iter().any(|c| c.info.id == listing.info.id) {
                    choices.push(DriverChoice {
                        info: listing.info.clone(),
                        installed: false,
                        size: listing.size,
                        installing: self.busy.contains(&listing.info.id),
                    });
                }
            }
        }
        choices.sort_by(|a, b| a.info.name.cmp(&b.info.name));
        choices
    }

    /// A provider's name, for messages.
    pub fn name(&self, id: &DriverId) -> String {
        match &self.listing {
            Listing::Ready(listings) => listings
                .iter()
                .find(|listing| listing.info.id == *id)
                .map(|listing| listing.info.name.clone()),
            _ => None,
        }
        .unwrap_or_else(|| id.to_string())
    }
}

/// `1.2 MB`, `380 KB`.
pub fn format_size(bytes: u64) -> String {
    #[expect(clippy::cast_precision_loss, reason = "sizes are shown rounded")]
    let bytes = bytes as f64;
    if bytes >= 1_000_000.0 {
        format!("{:.1} MB", bytes / 1_000_000.0)
    } else {
        format!("{:.0} KB", (bytes / 1_000.0).max(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(format_size(387_836), "388 KB");
        assert_eq!(format_size(1_250_000), "1.2 MB");
        assert_eq!(format_size(10), "1 KB");
    }
}
