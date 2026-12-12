//! An sRGB colour with straight alpha, the type the palette and theme sources work in.
//! It turns into gpui's `Hsla` and `Rgba` wherever an element wants one.

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const WHITE: Color = Color::from_rgb(1.0, 1.0, 1.0);
    pub const BLACK: Color = Color::from_rgb(0.0, 0.0, 0.0);
    pub const TRANSPARENT: Color = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub const fn from_rgb(r: f32, g: f32, b: f32) -> Color {
        Color { r, g, b, a: 1.0 }
    }

    pub const fn from_rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
        Color { r, g, b, a }
    }

    pub const fn from_rgb8(r: u8, g: u8, b: u8) -> Color {
        Color::from_rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
    }

    pub const fn hex(v: u32) -> Color {
        Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }
}

impl From<Color> for gpui::Rgba {
    fn from(c: Color) -> gpui::Rgba {
        gpui::Rgba {
            r: c.r,
            g: c.g,
            b: c.b,
            a: c.a,
        }
    }
}

impl From<Color> for gpui::Hsla {
    fn from(c: Color) -> gpui::Hsla {
        gpui::Rgba::from(c).into()
    }
}

/// A colour from a `0xRRGGBB` literal, usable in consts.
macro_rules! color {
    ($hex:expr) => {
        $crate::theme::color::Color::hex($hex)
    };
}
pub(crate) use color;
