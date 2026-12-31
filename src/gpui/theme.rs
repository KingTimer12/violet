//! Violet's palette on higanbana-gpui's theme tokens.

use higanbana_gpui::code::{SyntaxTheme, TokenStyle};
use higanbana_gpui::rgb;
use higanbana_gpui::{Color, Theme};

use crate::settings::ThemeChoice;

/// The theme for the user's choice. The system's own preference is not
/// read yet: it shows the dark theme, as Violet's default.
pub fn for_choice(choice: ThemeChoice) -> Theme {
    match choice {
        ThemeChoice::Light => light(),
        ThemeChoice::Dark | ThemeChoice::System => dark(),
    }
}

pub fn dark() -> Theme {
    let mut t = Theme::dark();
    t.background = rgb(0x0E0D13);
    t.foreground = rgb(0xECEAF4);
    t.card = rgb(0x1B1924);
    t.card_foreground = t.foreground;
    t.popover = rgb(0x1B1924);
    t.popover_foreground = t.foreground;
    t.primary = rgb(0x8B5CF6);
    t.primary_foreground = rgb(0xFFFFFF);
    t.primary_hover = rgb(0xA78BFA);
    t.primary_active = rgb(0x7C3AED);
    t.secondary = rgb(0x242130);
    t.secondary_foreground = t.foreground;
    t.secondary_hover = rgb(0x2D293C);
    t.muted = rgb(0x1B1924);
    t.muted_foreground = rgb(0xA9A4BA);
    t.accent = rgb(0x2D293C);
    t.accent_foreground = t.foreground;
    t.destructive = rgb(0xF87171);
    t.border = rgb(0x262331);
    t.input = rgb(0x262331);
    t.ring = rgb(0x8B5CF6);
    t.list_hover = rgb(0x242130);
    t.list_active = rgb(0x23173F);
    t.list_active_border = rgb(0x8B5CF6);
    t.success = rgb(0x34D399);
    t.warning = rgb(0xFBBF24);
    t.selection = rgb(0x8B5CF6).alpha(0.35);
    t.sidebar = rgb(0x14121B);
    t.sidebar_foreground = rgb(0xA9A4BA);
    t.sidebar_border = rgb(0x262331);
    t.sidebar_accent = rgb(0x242130);
    t.sidebar_accent_foreground = t.foreground;
    t.title_bar = rgb(0x14121B);
    t.title_bar_border = rgb(0x262331);
    shape(&mut t);
    t
}

pub fn light() -> Theme {
    let mut t = Theme::light();
    t.background = rgb(0xFFFFFF);
    t.foreground = rgb(0x1C1A26);
    t.card = rgb(0xFFFFFF);
    t.card_foreground = t.foreground;
    t.popover = rgb(0xFFFFFF);
    t.popover_foreground = t.foreground;
    t.primary = rgb(0x7C3AED);
    t.primary_foreground = rgb(0xFFFFFF);
    t.primary_hover = rgb(0x6D28D9);
    t.primary_active = rgb(0x5B21B6);
    t.secondary = rgb(0xEFEDF6);
    t.secondary_foreground = t.foreground;
    t.secondary_hover = rgb(0xE6E2F3);
    t.muted = rgb(0xF6F5FA);
    t.muted_foreground = rgb(0x5A5569);
    t.accent = rgb(0xE6E2F3);
    t.accent_foreground = t.foreground;
    t.destructive = rgb(0xDC2626);
    t.border = rgb(0xE3E0EC);
    t.input = rgb(0xE3E0EC);
    t.ring = rgb(0x7C3AED);
    t.list_hover = rgb(0xEFEDF6);
    t.list_active = rgb(0xF1EBFE);
    t.list_active_border = rgb(0x7C3AED);
    t.success = rgb(0x059669);
    t.warning = rgb(0xD97706);
    t.selection = rgb(0x7C3AED).alpha(0.25);
    t.sidebar = rgb(0xF6F5FA);
    t.sidebar_foreground = rgb(0x5A5569);
    t.sidebar_border = rgb(0xE3E0EC);
    t.sidebar_accent = rgb(0xEFEDF6);
    t.sidebar_accent_foreground = t.foreground;
    t.title_bar = rgb(0xF6F5FA);
    t.title_bar_border = rgb(0xE3E0EC);
    shape(&mut t);
    t
}

/// The faintest text, which the library has no token for.
pub const fn dim(t: &Theme) -> Color {
    rgb(if t.dark { 0x6F6982 } else { 0x938DA5 })
}

/// Inter's family name, once [`super::fonts_dir`] has it on disk. DirectWrite
/// names the family after its optical size too; asked for by another name,
/// the system's face shows instead.
pub const FONT: &str = if cfg!(windows) {
    "Inter Variable Text"
} else {
    "Inter Variable"
};

/// The type and the corners.
const fn shape(t: &mut Theme) {
    t.typography.family = FONT;
    t.typography.xs = 11.5;
    t.typography.sm = 13.0;
    t.typography.base = 13.5;
    t.radius = 6.0;
    t.radius_lg = 10.0;
}

/// The editor's colours.
pub fn syntax(t: &Theme) -> SyntaxTheme {
    let pick =
        |dark: u32, light: u32| Some(TokenStyle::new(rgb(if t.dark { dark } else { light })));
    let mut s = SyntaxTheme::from_theme(t);
    s.keyword = pick(0xC4B5FD, 0x7C3AED).map(TokenStyle::bold);
    s.ty = pick(0x67E8F9, 0x0E7490);
    s.string = pick(0x86EFAC, 0x15803D);
    s.number = pick(0xFDBA74, 0xC2410C);
    s.comment = pick(0x6F6982, 0x938DA5).map(TokenStyle::italic);
    s.quoted_identifier = pick(0x93C5FD, 0x1D4ED8);
    s.parameter = pick(0xF9A8D4, 0xBE185D);
    s.operator = pick(0xA9A4BA, 0x5A5569);
    s
}
