//! The preferences in `gui.json`, whose types hon has so the terminal app can back them up.

pub use hon::prefs::*;

use crate::look::Look;

/// The settings that change a page's pixels.
pub fn look(settings: &Settings) -> Look {
    Look {
        crop: settings.crop,
        contrast: settings.contrast,
        greyscale: settings.greyscale,
        invert: settings.invert,
    }
}
