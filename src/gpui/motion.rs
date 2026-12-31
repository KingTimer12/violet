//! The interface's one rhythm: how long things take to move and how they
//! ease. The library plays none of it when the system asks for less motion.
//!
//! What is here moves in painting alone: the view is not built again for
//! each frame.

use higanbana_gpui::prelude::*;
use higanbana_gpui::{Easing, ElementId, Enter, Transition};

/// Colours and edges answering the mouse.
pub const HOVER: Transition = Transition::ms(140);

/// Something showing where it was not.
pub const REVEAL: Transition = Transition::ms(260).easing(Easing::Custom(settle));

/// Light going out.
pub const FADE: Transition = Transition::ms(650);

/// Between one item of a list showing and the next.
const STEP_MS: u64 = 35;
/// Items past this one show with it: a long list is not waited for.
const STEPS: usize = 8;

/// Fast at first, then a long landing.
fn settle(t: f32) -> f32 {
    if t >= 1.0 {
        1.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * t)
    }
}

/// [`REVEAL`] for item `index` of a list.
pub fn stagger(index: usize) -> Transition {
    REVEAL.delay(index.min(STEPS) as u64 * STEP_MS)
}

pub trait Moves: Sized {
    /// Comes up into place once, as item `index` of what shows with it.
    fn rise(self, id: impl Into<ElementId>, index: usize) -> Self;
    /// Fades in once.
    fn appear(self, id: impl Into<ElementId>) -> Self;
    /// Its hover style comes and goes instead of snapping; needs an id.
    fn softly(self) -> Self;
}

impl<V> Moves for Element<V> {
    fn rise(self, id: impl Into<ElementId>, index: usize) -> Self {
        self.id(id).enter(Enter::from(0.0, 8.0), stagger(index))
    }

    fn appear(self, id: impl Into<ElementId>) -> Self {
        self.id(id).enter(Enter::fade(), REVEAL)
    }

    fn softly(self) -> Self {
        self.hover_transition(HOVER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_is_not_waited_for() {
        assert_eq!(stagger(8).delay, stagger(5_000).delay);
        let whole = stagger(5_000).delay + REVEAL.duration;
        assert!(whole.as_millis() <= 600, "{whole:?}");
    }

    #[test]
    fn the_easing_starts_and_lands() {
        assert!(settle(0.0).abs() < 1e-6 && (settle(1.0) - 1.0).abs() < 1e-6);
        assert!(settle(0.2) > 0.7);
    }
}
