//! Whether hon opens on the welcome: only for someone new, and never in the way of a comic
//! another app handed over.

/// What hon knows about this machine when it starts.
#[derive(Debug, Clone, Copy, Default)]
pub struct Evidence {
    /// The welcome version last finished.
    pub onboarded: u32,
    /// Series in the library, from the terminal app or an earlier GUI.
    pub library: bool,
    /// Library folders in `config.toml`.
    pub folders: bool,
    /// Installed sources.
    pub sources: bool,
    /// Started to open a comic or search for a title.
    pub opening: bool,
    /// Started with `--welcome`.
    pub asked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Welcome,
    App,
    /// Straight to the app, and the welcome counted as done: hon is set up already, from
    /// the terminal or before the welcome existed.
    SetUp,
}

pub fn decide(e: Evidence, current: u32) -> Decision {
    if e.asked {
        return Decision::Welcome;
    }
    if e.opening || e.onboarded >= current {
        return Decision::App;
    }
    if e.library || e.folders || e.sources {
        return Decision::SetUp;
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
    fn a_hon_set_up_in_the_terminal_skips_it() {
        for e in [
            Evidence {
                library: true,
                ..Evidence::default()
            },
            Evidence {
                folders: true,
                ..Evidence::default()
            },
            Evidence {
                sources: true,
                ..Evidence::default()
            },
        ] {
            assert_eq!(decide(e, V), Decision::SetUp, "{e:?}");
        }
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
            library: true,
            asked: true,
            ..Evidence::default()
        };
        assert_eq!(decide(e, V), Decision::Welcome);
    }
}
