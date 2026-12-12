//! How a box looks: its fill, ink, corners, outline and shadow. The theme's styles return a
//! [`Look`], and buttons ask for one per [`Status`].
//!
//! ```ignore
//! theme::floating().on(div()).p(px(16.)).child(…)
//! ```

use gpui::{Background, BoxShadow, Styled, point, px};

use crate::theme::Color;

/// What a button is going through, so its style can answer to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Active,
    Hovered,
    Pressed,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub color: Color,
    pub offset: f32,
    pub blur: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Look {
    pub background: Option<Background>,
    pub text: Option<Color>,
    pub radius: f32,
    /// Width and color.
    pub border: Option<(f32, Color)>,
    pub shadow: Option<Shadow>,
}

impl Look {
    pub fn fill(c: Color, radius: f32) -> Look {
        Look {
            background: Some(c.into()),
            radius,
            ..Look::default()
        }
    }

    pub fn text(mut self, c: Color) -> Look {
        self.text = Some(c);
        self
    }

    pub fn border(mut self, width: f32, c: Color) -> Look {
        self.border = Some((width, c));
        self
    }

    pub fn shadow(mut self, s: Shadow) -> Look {
        self.shadow = Some(s);
        self
    }

    /// Styles `e` (an element, or a hover or press refinement) to look like this. Every
    /// field is set, so a hover look replaces the resting one entirely.
    pub fn on<E: Styled>(&self, e: E) -> E {
        let mut e = e
            .bg(self.background.unwrap_or_else(|| Color::TRANSPARENT.into()))
            .rounded(px(self.radius));
        if let Some(c) = self.text {
            e = e.text_color(c);
        }
        let (width, color) = self.border.unwrap_or((0.0, Color::TRANSPARENT));
        e = e.border(px(width)).border_color(color);
        if let Some(s) = self.shadow {
            e = e.shadow(vec![BoxShadow {
                color: s.color.into(),
                offset: point(px(0.), px(s.offset)),
                blur_radius: px(s.blur),
                spread_radius: px(0.),
                inset: false,
            }]);
        }
        e
    }
}

impl From<Color> for Background {
    fn from(c: Color) -> Background {
        gpui::Hsla::from(c).into()
    }
}

impl From<Color> for gpui::Fill {
    fn from(c: Color) -> gpui::Fill {
        gpui::Hsla::from(c).into()
    }
}

/// A two-stop gradient towards `degrees` (0 is up, 90 is right).
pub fn gradient(degrees: f32, from: (f32, Color), to: (f32, Color)) -> Background {
    gpui::linear_gradient(
        degrees,
        gpui::linear_color_stop(from.1, from.0),
        gpui::linear_color_stop(to.1, to.0),
    )
}
