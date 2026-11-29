//! Whether hon opens on the welcome: until it's been finished once in hon-gui, and never in
//! the way of a comic another app handed over.
//!
//! A library, folders or sources set up in the terminal app don't skip it: the look and how
//! to read are hon-gui's own, and its folder and source steps show what's there already.

/// What hon knows about this start.
#[derive(Debug, Clone, Copy, Default)]
pub struct Evidence {
    /// The welcome version last finished.
    pub onboarded: u32,
    /// Started to open a comic or search for a title.
    pub opening: bool,
    /// Started with `--welcome`.
    pub asked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Welcome,
    App,
}

pub fn decide(e: Evidence, current: u32) -> Decision {
    if e.asked {
        return Decision::Welcome;
    }
    if e.opening || e.onboarded >= current {
        return Decision::App;
    }
    Decision::Welcome
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: u32 = 1;

    #[test]
    fn someone_new_gets_the_welcome() {
        assert_eq!(decide(Evidence::default(), V), Decision::Welcome);
    }

    #[test]
    fn finishing_it_once_is_enough() {
        let e = Evidence {
            onboarded: V,
            ..Evidence::default()
        };
        assert_eq!(decide(e, V), Decision::App);
    }

    #[test]
    fn a_comic_handed_over_opens_first() {
        let e = Evidence {
            opening: true,
            ..Evidence::default()
        };
        assert_eq!(
            decide(e, V),
            Decision::App,
            "and it's still to come next time"
        );
    }

    #[test]
    fn asking_for_it_always_shows_it() {
        let e = Evidence {
            onboarded: V,
            asked: true,
            ..Evidence::default()
        };
        assert_eq!(decide(e, V), Decision::Welcome);
    }
}
