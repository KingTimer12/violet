//! Violet's own light. Violet is where the visible spectrum ends: every
//! database keeps its colour, and all of them meet in one place.
//!
//! The light means something each time it shows. Along the title bar it is
//! the colour of the connection the open tab runs on; pulses cross it while
//! a query runs, and it flashes once with how the query ended.

use std::time::{Duration, Instant};

use higanbana_gpui::gfx::ShaderParams;
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Point, Shader, Signal, Theme};

use super::motion::{self, Moves};
use super::{Outcome, Shell, theme};

thread_local! {
    // Translated once: the library keeps what it compiles by handle.
    static LIGHT: Option<Shader> = shader("light", include_str!("shaders/light.wgsl"));
    static PRISM: Option<Shader> = shader("prism", include_str!("shaders/prism.wgsl"));
}

/// `source` ready to draw; without it what it lights is still there.
pub(super) fn shader(name: &str, source: &str) -> Option<Shader> {
    Shader::wgsl(source)
        .map_err(|error| log::error!("{name} shader: {error}"))
        .ok()
}

/// How long the light stays before it goes out.
const HOLD: Duration = Duration::from_millis(90);
/// The strands take this long to reach the logo and leave it.
const PRISM_IN: higanbana_gpui::Transition = higanbana_gpui::Transition::ms(1_100);
/// The welcome page's band of light, and where in it the logo is.
pub(super) const PRISM_HEIGHT: f32 = 236.0;
pub(super) const PRISM_LOGO: f32 = 118.0;

/// How the open tab's last run ended, and when.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ended {
    at: Instant,
    failed: bool,
}

/// What the light follows from one frame to the next.
#[derive(Debug)]
pub struct Light {
    /// The open tab, and whether it was running.
    tab: Option<(u64, bool)>,
    ended: Option<Ended>,
    /// Runs seen ending: each flash is a new one.
    count: usize,
    /// Where the mouse is over the welcome page's light.
    mouse: Signal<Point>,
}

/// Where the mouse is when it is not there.
const NOWHERE: Point = Point {
    x: -9_999.0,
    y: -9_999.0,
};

impl Default for Light {
    fn default() -> Self {
        Self {
            tab: None,
            ended: None,
            count: 0,
            mouse: Signal::new(NOWHERE),
        }
    }
}

impl Light {
    /// Notes the open tab. A run that ended behind another tab does not
    /// flash when that tab is opened.
    fn follow(&mut self, tab: Option<(u64, bool)>, failed: bool, now: Instant) {
        if let (Some((was, true)), Some((is, false))) = (self.tab, tab)
            && was == is
        {
            self.ended = Some(Ended { at: now, failed });
            self.count += 1;
        } else if self.tab.map(|(id, _)| id) != tab.map(|(id, _)| id) {
            self.ended = None;
        }
        self.tab = tab;
    }

    fn running(&self) -> bool {
        self.tab.is_some_and(|(_, running)| running)
    }
}

fn layer(shader: &Shader, params: ShaderParams) -> Element<Shell> {
    div().absolute().inset(0.0).shader(shader, params)
}

impl Shell {
    /// Every frame, before the title bar is drawn.
    pub(super) fn follow_light(&mut self, now: Instant) {
        let tab = self.tabs.get(self.active);
        let failed = tab.is_some_and(|tab| matches!(tab.outcome, Some(Outcome::Failed(_))));
        let open = tab.map(|tab| {
            let running = tab.running.is_some() || self.queued.contains_key(&tab.id);
            (tab.id, running)
        });
        self.light.follow(open, failed, now);
    }

    /// The colour of the connection the open tab runs on.
    fn tint(&self, theme: &Theme) -> Color {
        self.tabs
            .get(self.active)
            .and_then(|tab| self.profile(tab.connection?)?.color)
            .map_or(theme.ring, theme::tag)
    }

    /// The light along the title bar, behind what is in it.
    pub(super) fn title_light(&self, cx: &mut RenderCx<'_, Self>) -> Vec<Element<Self>> {
        let theme = cx.theme().clone();
        let Some(shader) = LIGHT.with(Clone::clone) else {
            return Vec::new();
        };
        let light = &self.light;
        let running = light.running();
        let params = |color: Color, mode: f32| {
            params![color, theme.title_bar_border, [190.0, 330.0, mode, 0.0]]
        };
        let strength = if theme.dark { 0.24 } else { 0.16 };
        let tint = self.tint(&theme).alpha(strength);
        // Only a query running asks for frames.
        let moving = running && !cx.reduce_motion();
        let mode = if moving { 1.0 } else { 0.0 };
        let mut layers = vec![layer(&shader.clone().animated(moving), params(tint, mode))];
        if running && !moving {
            layers.push(layer(&shader, params(theme.ring, 2.0)));
        }
        if let Some(ended) = light.ended.filter(|_| !running) {
            let color = if ended.failed {
                theme.destructive
            } else {
                theme.success
            };
            let held = cx.now().saturating_duration_since(ended.at);
            let lit = held < HOLD;
            if lit {
                cx.request_redraw_in(HOLD.saturating_sub(held));
            }
            layers.push(
                layer(&shader, params(color, 2.0))
                    .id(("light-ended", light.count))
                    .opacity(if lit { 1.0 } else { 0.0 })
                    .transition(motion::FADE),
            );
        }
        layers
    }

    /// The welcome page's light, with `logo` where the strands meet.
    pub(super) fn prism(
        &self,
        cx: &mut RenderCx<'_, Self>,
        logo: Element<Self>,
        size: f32,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let far = cx.animate_from("prism-in", 0.0, 1.0, PRISM_IN);
        let strength = if theme.dark { 0.9 } else { 0.8 };
        let params = move |mouse: Point| {
            params![
                [0.5, PRISM_LOGO, far, strength],
                [mouse.x, mouse.y, 0.0, 0.0],
                theme.ring
            ]
        };
        let mouse = self.light.mouse.clone();
        let band = PRISM.with(Clone::clone).map(|shader| {
            let lit = shader.clone();
            let now = params(mouse.get());
            layer(&shader, now).bind(&mouse, move |style, at| style.shader(&lit, params(*at)))
        });
        let (at, gone) = (mouse.clone(), mouse);
        div()
            .id("prism")
            .relative()
            .w_full()
            .h(PRISM_HEIGHT)
            .flex_shrink_0()
            .flex_col()
            .items_center()
            // The light follows the mouse in painting alone.
            .on_mouse_move_passive(move |_: &mut Self, event, _| at.set(event.local))
            .on_hover(move |_: &mut Self, over, _| {
                if !over {
                    gone.set(NOWHERE);
                }
            })
            .children(band)
            .child(
                div()
                    .mt(PRISM_LOGO - size / 2.0)
                    .child(logo)
                    .appear("prism-logo"),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shaders_translate() {
        assert!(LIGHT.with(Option::is_some) && PRISM.with(Option::is_some));
    }

    #[test]
    fn a_run_flashes_once_and_only_where_it_is_seen() {
        let now = Instant::now();
        let mut light = Light::default();
        light.follow(Some((1, true)), false, now);
        assert!(light.running() && light.ended.is_none());
        light.follow(Some((1, false)), true, now);
        assert_eq!(
            light.ended,
            Some(Ended {
                at: now,
                failed: true
            })
        );
        light.follow(Some((1, false)), true, now + HOLD);
        assert_eq!(
            (light.ended.map(|ended| ended.at), light.count),
            (Some(now), 1)
        );
        // Another tab, whose run ended while this one was open.
        light.follow(Some((2, false)), false, now);
        assert!(light.ended.is_none());
        light.follow(Some((2, true)), false, now);
        light.follow(Some((1, false)), false, now);
        assert!(light.ended.is_none());
    }
}
