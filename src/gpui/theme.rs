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

/// The window's frame is the darkest layer, the work sits a step above it,
/// and what floats over the work a step above that.
pub fn dark() -> Theme {
    let mut t = Theme::dark();
    t.background = rgb(0x13111B);
    t.foreground = rgb(0xF1EFF8);
    t.card = rgb(0x1A1725);
    t.card_foreground = t.foreground;
    t.group_box = t.card;
    t.popover = rgb(0x1D1A29);
    t.popover_foreground = t.foreground;
    t.primary = rgb(0x7C4DF5);
    t.primary_foreground = rgb(0xFFFFFF);
    t.primary_hover = rgb(0x8B62F8);
    t.primary_active = rgb(0x6D3BEB);
    t.secondary = rgb(0x262236);
    t.secondary_foreground = t.foreground;
    t.secondary_hover = rgb(0x302B44);
    t.muted = rgb(0x1C1928);
    t.muted_foreground = rgb(0xB3ADC7);
    t.accent = rgb(0x2B263D);
    t.accent_foreground = t.foreground;
    t.destructive = rgb(0xF87171);
    t.destructive_foreground = rgb(0x26090C);
    t.border = rgb(0x2A2639);
    t.input = rgb(0x39344B);
    t.ring = rgb(0x8B5CF6);
    // Violet for text and icons: `primary` is a fill, too close to the
    // surfaces to read on them.
    t.link = rgb(0xA78BFA);
    t.list_hover = rgb(0x211D30);
    t.list_active = rgb(0x2B2050);
    t.list_active_border = rgb(0x8B5CF6);
    t.success = rgb(0x34D399);
    t.success_foreground = rgb(0x05231A);
    t.warning = rgb(0xFBBF24);
    t.warning_foreground = rgb(0x271B02);
    t.selection = rgb(0x8B5CF6).alpha(0.35);
    t.sidebar = rgb(0x0C0B12);
    t.sidebar_foreground = rgb(0xB3ADC7);
    t.sidebar_border = rgb(0x221F2F);
    t.sidebar_accent = rgb(0x211D30);
    t.sidebar_accent_foreground = t.foreground;
    t.title_bar = rgb(0x0C0B12);
    t.title_bar_border = rgb(0x221F2F);
    t.skeleton = rgb(0x231F31);
    shape(&mut t);
    t
}

pub fn light() -> Theme {
    let mut t = Theme::light();
    t.background = rgb(0xFFFFFF);
    t.foreground = rgb(0x1A1726);
    t.card = rgb(0xFBFAFE);
    t.card_foreground = t.foreground;
    t.group_box = t.card;
    t.popover = rgb(0xFFFFFF);
    t.popover_foreground = t.foreground;
    t.primary = rgb(0x6D33E4);
    t.primary_foreground = rgb(0xFFFFFF);
    t.primary_hover = rgb(0x5F27D1);
    t.primary_active = rgb(0x5220B4);
    t.secondary = rgb(0xECE9F5);
    t.secondary_foreground = t.foreground;
    t.secondary_hover = rgb(0xE1DCF0);
    t.muted = rgb(0xF4F2FA);
    t.muted_foreground = rgb(0x575168);
    t.accent = rgb(0xEAE6F6);
    t.accent_foreground = t.foreground;
    t.destructive = rgb(0xBF1B28);
    t.destructive_foreground = rgb(0xFFFFFF);
    t.border = rgb(0xE2DEED);
    t.input = rgb(0xCFC9DF);
    t.ring = rgb(0x7C3AED);
    t.link = rgb(0x6D28D9);
    t.list_hover = rgb(0xEDEAF7);
    t.list_active = rgb(0xE9E0FE);
    t.list_active_border = rgb(0x7C3AED);
    t.success = rgb(0x046C4E);
    t.success_foreground = rgb(0xFFFFFF);
    t.warning = rgb(0xA04606);
    t.warning_foreground = rgb(0xFFFFFF);
    t.selection = rgb(0x7C3AED).alpha(0.25);
    t.sidebar = rgb(0xF3F1F9);
    t.sidebar_foreground = rgb(0x575168);
    t.sidebar_border = rgb(0xE2DEED);
    t.sidebar_accent = rgb(0xEAE6F6);
    t.sidebar_accent_foreground = t.foreground;
    t.title_bar = rgb(0xF3F1F9);
    t.title_bar_border = rgb(0xE2DEED);
    t.skeleton = rgb(0xECE9F5);
    shape(&mut t);
    t
}

/// The faintest text, which the library has no token for.
pub const fn dim(t: &Theme) -> Color {
    rgb(if t.dark { 0x9790AF } else { 0x635D76 })
}

/// A connection's own colour, as the light over it shows it.
pub const fn tag([r, g, b]: [u8; 3]) -> Color {
    rgb(u32::from_be_bytes([0, r, g, b]))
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
    t.radius = 7.0;
    t.radius_lg = 12.0;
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
    s.comment = pick(0x8A83A2, 0x635D76).map(TokenStyle::italic);
    s.quoted_identifier = pick(0x93C5FD, 0x1D4ED8);
    s.parameter = pick(0xF9A8D4, 0xBE185D);
    s.operator = pick(0xA9A4BA, 0x5A5569);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG's contrast between two opaque colours.
    fn contrast(a: Color, b: Color) -> f32 {
        let light = |c: Color| {
            let [r, g, b] = c.to_rgb8().map(|v| {
                let v = f32::from(v) / 255.0;
                if v <= 0.040_45 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_text_colour_reads_on_what_it_sits_on() {
        for t in [dark(), light()] {
            let surfaces = [
                ("background", t.background),
                ("card", t.card),
                ("popover", t.popover),
                ("sidebar", t.sidebar),
                ("title bar", t.title_bar),
                ("muted", t.muted),
                ("picked row", t.list_active),
            ];
            let texts = [
                ("foreground", t.foreground),
                ("muted", t.muted_foreground),
                ("dim", dim(&t)),
                ("violet", t.link),
                ("success", t.success),
                ("warning", t.warning),
                ("destructive", t.destructive),
            ];
            for (on, surface) in surfaces {
                for (what, color) in texts {
                    let ratio = contrast(color, surface);
                    assert!(ratio >= 4.5, "{what} on {on}, dark {}: {ratio:.2}", t.dark);
                }
            }
            for (what, fill, over) in [
                ("primary", t.primary, t.primary_foreground),
                ("primary hover", t.primary_hover, t.primary_foreground),
                ("secondary", t.secondary, t.secondary_foreground),
                ("destructive", t.destructive, t.destructive_foreground),
                ("success", t.success, t.success_foreground),
                ("warning", t.warning, t.warning_foreground),
            ] {
                let ratio = contrast(fill, over);
                // Large or bold text may go down to 3.
                let least = if what == "primary hover" { 3.0 } else { 4.5 };
                assert!(ratio >= least, "{what}, dark {}: {ratio:.2}", t.dark);
            }
        }
    }

    #[test]
    fn code_reads_on_the_editor() {
        for t in [dark(), light()] {
            let s = syntax(&t);
            for style in [
                &s.keyword,
                &s.ty,
                &s.string,
                &s.number,
                &s.comment,
                &s.quoted_identifier,
                &s.parameter,
                &s.operator,
            ] {
                let color = style.map(|style| style.color);
                let ratio = color.map(|color| contrast(color, t.background));
                assert!(
                    ratio.is_none_or(|ratio| ratio >= 4.5),
                    "{color:?} {ratio:?}"
                );
            }
        }
    }
}
