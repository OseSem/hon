//! Where a click on the page goes, by layout, as Mihon lays its tap zones out.

use crate::settings::Zones;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The previous page, or up a screen in the strip.
    Back,
    /// The next page, or down a screen in the strip.
    Forward,
    /// Show or hide the bars.
    Bars,
}

/// What a click at (`x`, `y`), each 0 to 1 across the page area, does. `mirror` swaps back
/// and forward, for right-to-left reading and for the invert setting.
pub fn action(zones: Zones, x: f32, y: f32, mirror: bool) -> Action {
    let third = 1.0 / 3.0;
    let raw = match zones {
        Zones::Off => Action::Bars,
        Zones::Edges if x < third => Action::Back,
        Zones::Edges if x > 2.0 * third => Action::Forward,
        Zones::Edges => Action::Bars,
        Zones::LShape if x < third => Action::Back,
        Zones::LShape if x > 2.0 * third => Action::Forward,
        Zones::LShape if y < third => Action::Back,
        Zones::LShape if y > 2.0 * third => Action::Forward,
        Zones::LShape => Action::Bars,
        Zones::Kindle if x < third => Action::Back,
        Zones::Kindle if y < 0.25 => Action::Bars,
        Zones::Kindle => Action::Forward,
    };
    match (raw, mirror) {
        (Action::Back, true) => Action::Forward,
        (Action::Forward, true) => Action::Back,
        (a, _) => a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_turn_at_the_sides_and_show_the_bars_in_the_middle() {
        assert_eq!(action(Zones::Edges, 0.1, 0.5, false), Action::Back);
        assert_eq!(action(Zones::Edges, 0.5, 0.1, false), Action::Bars);
        assert_eq!(action(Zones::Edges, 0.9, 0.9, false), Action::Forward);
    }

    #[test]
    fn right_to_left_turns_forward_on_the_left() {
        assert_eq!(action(Zones::Edges, 0.1, 0.5, true), Action::Forward);
        assert_eq!(action(Zones::Edges, 0.9, 0.5, true), Action::Back);
        assert_eq!(action(Zones::Edges, 0.5, 0.5, true), Action::Bars);
    }

    #[test]
    fn l_shape_uses_the_top_and_bottom_of_the_middle_too() {
        assert_eq!(action(Zones::LShape, 0.5, 0.1, false), Action::Back);
        assert_eq!(action(Zones::LShape, 0.5, 0.5, false), Action::Bars);
        assert_eq!(action(Zones::LShape, 0.5, 0.9, false), Action::Forward);
        assert_eq!(action(Zones::LShape, 0.1, 0.9, false), Action::Back);
    }

    #[test]
    fn kindle_goes_forward_almost_everywhere() {
        assert_eq!(action(Zones::Kindle, 0.2, 0.9, false), Action::Back);
        assert_eq!(action(Zones::Kindle, 0.6, 0.1, false), Action::Bars);
        assert_eq!(action(Zones::Kindle, 0.6, 0.6, false), Action::Forward);
    }

    #[test]
    fn off_only_shows_the_bars() {
        assert_eq!(action(Zones::Off, 0.05, 0.5, false), Action::Bars);
        assert_eq!(action(Zones::Off, 0.95, 0.5, true), Action::Bars);
    }
}
