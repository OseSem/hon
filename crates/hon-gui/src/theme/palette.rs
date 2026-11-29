//! The colors hon draws with, and how a theme's few colors become all of them.

use iced::{Color, color};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub bg: Color,
    /// Below the background: the sidebar and the reader's bars.
    pub deep: Color,
    /// Cards and grouped rows.
    pub surface: Color,
    /// Menus, floating panels, a card under the pointer.
    pub raised: Color,
    pub line: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub accent: Color,
    /// Text and icons on the accent.
    pub on_accent: Color,
    pub danger: Color,
    pub success: Color,
    /// The reader's paper backdrop: a page's own off-white, so its edges vanish.
    pub paper: Color,
    pub light: bool,
}

impl Palette {
    /// hon's own look: near-black with one loud yellow.
    pub const DARK: Palette = Palette {
        bg: color!(0x0d0d10),
        deep: color!(0x070709),
        surface: color!(0x17171c),
        raised: color!(0x23232a),
        line: color!(0x2c2c35),
        text: color!(0xf5f5f7),
        muted: color!(0xa6a6b3),
        faint: color!(0x6c6c79),
        accent: color!(0xffd23f),
        on_accent: color!(0x191300),
        danger: color!(0xff6b6b),
        success: color!(0x4ade80),
        paper: color!(0xf2efe8),
        light: false,
    };

    /// macOS Finder's graphite, measured off a Finder window in dark mode, with hon's yellow.
    pub const GRAPHITE: Palette = Palette {
        bg: color!(0x26282d),
        deep: color!(0x1d1f23),
        surface: color!(0x30333a),
        raised: color!(0x3b3e46),
        line: color!(0x464952),
        ..Palette::DARK
    };

    /// Warm off-white, with the yellow deepened to gold so it reads on white.
    pub const LIGHT: Palette = Palette {
        bg: color!(0xf5f4f0),
        deep: color!(0xebe9e3),
        surface: color!(0xffffff),
        raised: color!(0xe4e2dc),
        line: color!(0xd6d4cd),
        text: color!(0x141417),
        muted: color!(0x55555f),
        faint: color!(0x808089),
        accent: color!(0xa87600),
        on_accent: color!(0x1a1300),
        danger: color!(0xc92a2a),
        success: color!(0x1b8a4a),
        paper: color!(0xf2efe8),
        light: true,
    };
}

/// What a theme says about itself. Only the first three are needed; [`derive`] works out
/// the rest from them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Base {
    pub bg: Color,
    pub text: Color,
    pub accent: Color,
    pub deep: Option<Color>,
    pub surface: Option<Color>,
    pub raised: Option<Color>,
    pub line: Option<Color>,
    pub muted: Option<Color>,
    pub faint: Option<Color>,
    pub on_accent: Option<Color>,
    pub danger: Option<Color>,
    pub success: Option<Color>,
    /// `None`: told by how bright the background is.
    pub light: Option<bool>,
}

impl Base {
    pub fn new(bg: Color, text: Color, accent: Color) -> Base {
        Base {
            bg,
            text,
            accent,
            ..Base::default()
        }
    }
}

/// A full palette from a theme's colors, kept readable: text, marks and the accent are
/// moved away from the background until they stand out from it.
pub fn derive(b: &Base) -> Palette {
    let light = b.light.unwrap_or_else(|| luminance(b.bg) > 0.4);
    let hon = if light { Palette::LIGHT } else { Palette::DARK };
    let bg = b.bg;
    let text = ensure(b.text, bg, 7.0);
    let accent = ensure(b.accent, bg, 3.0);
    let tone = |t| mix(bg, text, t);
    let deep = if light {
        tone(0.04)
    } else {
        mix(bg, Color::BLACK, 0.45)
    };
    let surface = if light {
        mix(bg, Color::WHITE, 0.7)
    } else {
        tone(0.06)
    };
    Palette {
        bg,
        deep: b.deep.unwrap_or(deep),
        surface: b.surface.unwrap_or(surface),
        raised: b.raised.unwrap_or(tone(0.12)),
        line: b.line.unwrap_or(tone(0.17)),
        text,
        muted: ensure(b.muted.unwrap_or(mix(text, bg, 0.35)), bg, 4.5),
        faint: ensure(b.faint.unwrap_or(mix(text, bg, 0.55)), bg, 2.6),
        accent,
        on_accent: b
            .on_accent
            .filter(|&c| contrast(c, accent) >= 4.5)
            .unwrap_or_else(|| on(accent)),
        danger: ensure(b.danger.unwrap_or(hon.danger), bg, 3.0),
        success: ensure(b.success.unwrap_or(hon.success), bg, 3.0),
        paper: hon.paper,
        light,
    }
}

/// Near-black or white, whichever reads better on `c`.
pub fn on(c: Color) -> Color {
    let dark = color!(0x141414);
    if contrast(dark, c) >= contrast(Color::WHITE, c) {
        dark
    } else {
        Color::WHITE
    }
}

/// `#rrggbb` or `rrggbb`; a trailing alpha byte (`#rrggbbaa`) is ignored.
pub fn hex(s: &str) -> Option<Color> {
    let s = s.trim().trim_matches(|c| c == '"' || c == '\'');
    let s = s.strip_prefix('#').unwrap_or(s);
    let s = match s.len() {
        6 => s,
        8 => &s[..6],
        _ => return None,
    };
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

pub fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

/// WCAG relative luminance.
pub fn luminance(c: Color) -> f32 {
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG contrast ratio, 1 to 21.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `c`, lightened or darkened away from `bg` until their contrast reaches `ratio`, or as far
/// as it goes.
fn ensure(c: Color, bg: Color, ratio: f32) -> Color {
    if contrast(c, bg) >= ratio {
        return c;
    }
    let (h, s, mut l) = hsl(c);
    let up = luminance(bg) < 0.4;
    let mut out = c;
    for _ in 0..50 {
        l = if up { l + 0.02 } else { l - 0.02 }.clamp(0.0, 1.0);
        out = from_hsl(h, s, l);
        if contrast(out, bg) >= ratio || l <= 0.0 || l >= 1.0 {
            break;
        }
    }
    out
}

pub(crate) fn hsl(c: Color) -> (f32, f32, f32) {
    let (max, min) = (c.r.max(c.g).max(c.b), c.r.min(c.g).min(c.b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-5);
    let h = if max == c.r {
        ((c.g - c.b) / d).rem_euclid(6.0)
    } else if max == c.g {
        (c.b - c.r) / d + 2.0
    } else {
        (c.r - c.g) / d + 4.0
    };
    (h * 60.0, s.min(1.0), l)
}

pub(crate) fn from_hsl(h: f32, s: f32, l: f32) -> Color {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Color::from_rgb(r + m, g + m, b + m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn readable(p: &Palette) {
        assert!(contrast(p.text, p.bg) >= 7.0, "text {p:?}");
        assert!(contrast(p.muted, p.bg) >= 4.5, "muted {p:?}");
        assert!(contrast(p.faint, p.bg) >= 2.6, "faint {p:?}");
        assert!(contrast(p.accent, p.bg) >= 3.0, "accent {p:?}");
        assert!(contrast(p.on_accent, p.accent) >= 4.5, "on accent {p:?}");
        assert!(contrast(p.danger, p.bg) >= 3.0, "danger {p:?}");
    }

    #[test]
    fn hons_own_palettes_are_readable() {
        for p in [Palette::DARK, Palette::GRAPHITE, Palette::LIGHT] {
            readable(&p);
        }
    }

    #[test]
    fn a_theme_with_everything_given_comes_back_as_it_was() {
        let p = Palette::DARK;
        let base = Base {
            deep: Some(p.deep),
            surface: Some(p.surface),
            raised: Some(p.raised),
            line: Some(p.line),
            muted: Some(p.muted),
            faint: Some(p.faint),
            on_accent: Some(p.on_accent),
            danger: Some(p.danger),
            success: Some(p.success),
            light: Some(false),
            ..Base::new(p.bg, p.text, p.accent)
        };
        assert_eq!(derive(&base), p);
    }

    #[test]
    fn weak_colors_are_pushed_until_they_read() {
        // Dim text and a dark accent on a dark background, and a pale accent on a light one.
        let dark = derive(&Base::new(
            color!(0x1a1b26),
            color!(0x3a3b46),
            color!(0x202a40),
        ));
        readable(&dark);
        assert!(!dark.light);
        let light = derive(&Base::new(
            color!(0xfaf4ed),
            color!(0x575279),
            color!(0xf6d9a0),
        ));
        readable(&light);
        assert!(light.light);
    }

    #[test]
    fn colors_that_read_are_left_alone() {
        let c = color!(0x7aa2f7);
        assert_eq!(ensure(c, color!(0x1a1b26), 3.0), c);
    }

    #[test]
    fn hex_takes_the_usual_spellings() {
        let orange = Some(Color::from_rgb8(255, 128, 0));
        assert_eq!(hex("#ff8000"), orange);
        assert_eq!(hex("ff8000"), orange);
        assert_eq!(hex("\"#FF8000\""), orange);
        assert_eq!(hex("#ff8000cc"), orange);
        assert_eq!(hex("#f80"), None);
        assert_eq!(hex("nope00"), None);
    }

    #[test]
    fn hsl_round_trips() {
        for c in [
            color!(0x10204a),
            color!(0xf1c39a),
            color!(0x35c46b),
            color!(0x808080),
        ] {
            let (h, s, l) = hsl(c);
            let back = from_hsl(h, s, l);
            assert!((back.r - c.r).abs() < 0.01, "{c:?}");
            assert!((back.g - c.g).abs() < 0.01, "{c:?}");
            assert!((back.b - c.b).abs() < 0.01, "{c:?}");
        }
    }
}
