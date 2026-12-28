//! hon's look: near-black with one loud yellow, artwork doing the rest. Each series brings
//! its own color, taken from its cover, to its page and to the reader. All text is Figtree;
//! icons are Lucide.

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::FontWeight;

use crate::ui::input::Ink;
use crate::ui::style::{Shadow, gradient};
use crate::ui::{Look, Status};

pub mod color;
pub(crate) mod palette;
pub mod source;
pub mod watch;

pub use color::Color;
pub use palette::{Base, Palette, alpha, derive, hex, mix, on};
use palette::{from_hsl, hsl};

static COLORS: RwLock<Palette> = RwLock::new(Palette::DARK);
static COVER_COLORS: AtomicBool = AtomicBool::new(true);

/// The palette everything is drawn with now.
pub fn colors() -> Palette {
    *COLORS.read().unwrap_or_else(|e| e.into_inner())
}

/// Draws with `palette` from the next frame on. `cover_colors` lets each series bring its
/// cover's color; without it everything takes the palette's accent.
pub fn set(palette: Palette, cover_colors: bool) {
    *COLORS.write().unwrap_or_else(|e| e.into_inner()) = palette;
    COVER_COLORS.store(cover_colors, Ordering::Relaxed);
}

/// Whether series bring their cover's color (`set`'s `cover_colors`).
pub fn cover_colors() -> bool {
    COVER_COLORS.load(Ordering::Relaxed)
}

pub const FONTS: [&[u8]; 7] = [
    include_bytes!("../../assets/fonts/Figtree-Regular.ttf"),
    include_bytes!("../../assets/fonts/Figtree-Medium.ttf"),
    include_bytes!("../../assets/fonts/Figtree-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/Figtree-Bold.ttf"),
    include_bytes!("../../assets/fonts/Figtree-ExtraBold.ttf"),
    include_bytes!("../../assets/fonts/Figtree-Black.ttf"),
    include_bytes!("../../assets/icons/lucide.ttf"),
];

/// Hands gpui hon's fonts: Figtree and the Lucide icons.
pub fn load_fonts(cx: &gpui::App) -> anyhow::Result<()> {
    let fonts = FONTS
        .iter()
        .map(|f| std::borrow::Cow::Borrowed(*f))
        .collect();
    cx.text_system().add_fonts(fonts)
}

/// A family and weight to set text in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Font {
    pub family: &'static str,
    pub weight: FontWeight,
}

const fn figtree(weight: FontWeight) -> Font {
    Font {
        family: "Figtree",
        weight,
    }
}

pub const BODY: Font = figtree(FontWeight::MEDIUM);
pub const SEMI: Font = figtree(FontWeight::SEMIBOLD);
pub const BOLD: Font = figtree(FontWeight::BOLD);
pub const HEAVY: Font = figtree(FontWeight::EXTRA_BOLD);
pub const BLACK: Font = figtree(FontWeight::BLACK);
pub const ICONS: Font = Font {
    family: "lucide",
    weight: FontWeight::NORMAL,
};

/// Lucide glyphs.
pub mod icon {
    pub const HOME: char = '\u{e0f8}';
    pub const COMPASS: char = '\u{e09f}';
    pub const LIBRARY: char = '\u{e105}';
    pub const SEARCH: char = '\u{e154}';
    pub const SETTINGS: char = '\u{e157}';
    pub const LEFT: char = '\u{e072}';
    pub const PLAY: char = '\u{e13f}';
    pub const CIRCLE_CHECK: char = '\u{e225}';
    pub const CIRCLE: char = '\u{e07a}';
    pub const STAR: char = '\u{e179}';
    pub const LIST: char = '\u{e10b}';
    pub const GRID: char = '\u{e104}';
    pub const SORT: char = '\u{e380}';
    pub const PANEL: char = '\u{e12d}';
    pub const COLUMNS: char = '\u{e09c}';
    pub const CLOSE: char = '\u{e1b1}';
    pub const KEYBOARD: char = '\u{e283}';
    pub const SCROLL: char = '\u{e4d5}';
    pub const PAGE: char = '\u{e37a}';
    pub const FLAME: char = '\u{e0d7}';
    pub const BOOK: char = '\u{e063}';
    pub const BOOKMARK: char = '\u{e064}';
    pub const DOWNLOADED: char = '\u{e0b6}';
    pub const DOWNLOAD: char = '\u{e07c}';
    pub const BELL: char = '\u{e05d}';
    pub const CLOCK: char = '\u{e08b}';
    pub const BOOKMARKED: char = '\u{e523}';
    pub const ZOOM: char = '\u{e1b5}';
    pub const MAGNIFIER: char = '\u{e53b}';
    pub const ROTATE: char = '\u{e14c}';
    pub const FULLSCREEN: char = '\u{e115}';
    pub const WINDOWED: char = '\u{e11d}';
    pub const SLIDERS: char = '\u{e299}';
    pub const SAVE: char = '\u{e540}';
    pub const ARCHIVE: char = '\u{e045}';
    pub const PAUSE: char = '\u{e131}';
    pub const SKIP_BACK: char = '\u{e162}';
    pub const SKIP_FORWARD: char = '\u{e163}';
    pub const PUZZLE: char = '\u{e29b}';
    pub const REFRESH: char = '\u{e148}';
    pub const PLUS: char = '\u{e140}';
    pub const TRASH: char = '\u{e18d}';
    pub const GLOBE: char = '\u{e0eb}';
    pub const FOLDER: char = '\u{e0dc}';
    pub const GIT: char = '\u{e0e5}';
    pub const KEY: char = '\u{e4a7}';
    pub const ALERT: char = '\u{e07b}';
    pub const FOLDER_PLUS: char = '\u{e0de}';
    pub const TERMINAL: char = '\u{e184}';
    pub const INFO: char = '\u{e0fe}';
    pub const APP_WINDOW: char = '\u{e42a}';
    pub const PALETTE: char = '\u{e1dc}';
    pub const HISTORY: char = '\u{e1f4}';
    pub const LINK: char = '\u{e107}';
    pub const LOG_IN: char = '\u{e110}';
    pub const LOG_OUT: char = '\u{e111}';
    pub const EXTERNAL: char = '\u{e0bd}';
    pub const ARROW_LEFT: char = '\u{e04c}';
    pub const ARROW_RIGHT: char = '\u{e04d}';
    pub const MINUS: char = '\u{e11f}';
    pub const MAXIMIZE: char = '\u{e16a}';
    pub const RESTORE: char = '\u{e0a2}';
    pub const RIGHT: char = '\u{e073}';
    pub const DOWN: char = '\u{e071}';
    pub const HEADPHONES: char = '\u{e0f4}';
    pub const TEXT_SIZE: char = '\u{e58b}';
    pub const CONTENTS: char = '\u{e622}';
    pub const EXPORT: char = '\u{e31a}';
    pub const TAG: char = '\u{e182}';
    pub const GRIP: char = '\u{e0ee}';
    pub const PENCIL: char = '\u{e1f8}';
    pub const CHECK: char = '\u{e070}';
    pub const SQUARE: char = '\u{e16a}';
    pub const SQUARE_CHECK: char = '\u{e55d}';
}

/// A series' color for marks on the background: its cover's hue, saturated, and bright on a
/// dark palette or deep on a light one. The accent when the cover has no color to speak of,
/// or series colors are off.
pub fn vivid(cover: Option<Color>) -> Color {
    let c = colors();
    let l = if c.light { 0.38 } else { 0.66 };
    match series_hue(cover) {
        Some((h, s)) => from_hsl(h, (s * 1.25).clamp(0.55, 0.9), l),
        None => c.accent,
    }
}

/// A series' color as a backdrop: the same hue, deep enough for white text on a dark
/// palette, pale enough for dark text on a light one.
pub fn deep(cover: Option<Color>) -> Color {
    let c = colors();
    match series_hue(cover) {
        Some((h, s)) if c.light => from_hsl(h, (s * 0.9).clamp(0.3, 0.6), 0.86),
        Some((h, s)) => from_hsl(h, (s * 1.1).clamp(0.35, 0.7), 0.24),
        None => mix(c.surface, c.text, 0.07),
    }
}

fn series_hue(cover: Option<Color>) -> Option<(f32, f32)> {
    if !COVER_COLORS.load(Ordering::Relaxed) {
        return None;
    }
    let (h, s, _) = hsl(cover?);
    (s > 0.12).then_some((h, s))
}

/// A fill under the pointer: lighter.
fn lift(c: Color) -> Color {
    mix(c, Color::WHITE, 0.3)
}

/// A fill being pressed: darker.
fn press(c: Color) -> Color {
    mix(c, Color::BLACK, 0.1)
}

fn plain(background: Option<Color>, text: Color, radius: f32) -> Look {
    Look {
        background: background.map(Into::into),
        text: Some(text),
        radius,
        ..Look::default()
    }
}

/// The one thing to do on a screen: a yellow pill.
pub fn primary(status: Status) -> Look {
    let background = match status {
        Status::Hovered => lift(colors().accent),
        Status::Pressed => press(colors().accent),
        Status::Disabled => colors().raised,
        Status::Active => colors().accent,
    };
    let ink = if status == Status::Disabled {
        colors().faint
    } else {
        colors().on_accent
    };
    plain(Some(background), ink, 100.0)
}

/// Other actions beside it: a frosted pill.
pub fn secondary(status: Status) -> Look {
    let a = match status {
        Status::Hovered => 0.2,
        Status::Pressed => 0.26,
        _ => 0.12,
    };
    plain(Some(alpha(colors().text, a)), colors().text, 100.0)
}

/// Quiet actions: text that lights up on hover.
pub fn ghost(status: Status) -> Look {
    match status {
        Status::Hovered => plain(Some(alpha(colors().text, 0.08)), colors().text, 8.0),
        Status::Pressed => plain(Some(alpha(colors().text, 0.14)), colors().text, 8.0),
        Status::Disabled => plain(None, alpha(colors().faint, 0.6), 8.0),
        Status::Active => plain(None, colors().muted, 8.0),
    }
}

/// A round icon button; `on` fills it with the accent.
pub fn round_icon(on: bool) -> impl Fn(Status) -> Look {
    move |status| {
        if on {
            return plain(Some(colors().accent), colors().on_accent, 100.0);
        }
        match status {
            Status::Hovered => plain(Some(alpha(colors().text, 0.12)), colors().text, 100.0),
            Status::Pressed => plain(Some(alpha(colors().text, 0.18)), colors().text, 100.0),
            Status::Disabled => plain(None, alpha(colors().faint, 0.5), 100.0),
            Status::Active => plain(None, colors().muted, 100.0),
        }
    }
}

/// One choice in a segmented control.
pub fn segment(on: bool) -> impl Fn(Status) -> Look {
    move |status| match (on, status) {
        (true, _) => plain(Some(alpha(colors().text, 0.16)), colors().text, 7.0),
        (false, Status::Hovered | Status::Pressed) => {
            plain(Some(alpha(colors().text, 0.06)), colors().text, 7.0)
        }
        _ => plain(None, colors().muted, 7.0),
    }
}

/// An on/off switch: yellow when on. The track's color and the knob's.
pub fn switch(on: bool, hovered: bool) -> (Color, Color) {
    let track = match (on, hovered) {
        (true, false) => colors().accent,
        (true, true) => lift(colors().accent),
        (false, false) => alpha(colors().text, 0.16),
        (false, true) => alpha(colors().text, 0.24),
    };
    let knob = if on {
        colors().on_accent
    } else {
        colors().text
    };
    (track, knob)
}

/// A key, as the keyboard settings show it.
pub fn keycap() -> Look {
    Look::fill(colors().raised, 6.0).border(1.0, colors().line)
}

/// The track a segmented control sits in.
pub fn segments() -> Look {
    Look::fill(alpha(colors().text, 0.06), 9.0)
}

/// A filter tab: a pill, white when chosen.
pub fn tab(on: bool) -> impl Fn(Status) -> Look {
    move |status| match (on, status) {
        (true, _) => plain(Some(colors().text), colors().bg, 100.0),
        (false, Status::Hovered | Status::Pressed) => {
            plain(Some(alpha(colors().text, 0.16)), colors().text, 100.0)
        }
        _ => plain(Some(alpha(colors().text, 0.08)), colors().text, 100.0),
    }
}

/// A sidebar entry.
pub fn nav(active: bool) -> impl Fn(Status) -> Look {
    move |status| match (active, status) {
        (true, _) => plain(Some(alpha(colors().text, 0.1)), colors().text, 8.0),
        (false, Status::Hovered | Status::Pressed) => {
            plain(Some(alpha(colors().text, 0.05)), colors().text, 8.0)
        }
        _ => plain(None, colors().muted, 8.0),
    }
}

/// A row in a list: invisible until hovered.
pub fn row(status: Status) -> Look {
    match status {
        Status::Hovered => plain(Some(alpha(colors().text, 0.06)), colors().text, 8.0),
        Status::Pressed => plain(Some(alpha(colors().text, 0.1)), colors().text, 8.0),
        _ => plain(None, colors().text, 8.0),
    }
}

/// A cover card: a plate appears under it on hover.
pub fn card(status: Status) -> Look {
    match status {
        Status::Hovered | Status::Pressed => {
            plain(Some(alpha(colors().text, 0.07)), colors().text, 12.0)
        }
        _ => plain(None, colors().text, 12.0),
    }
}

/// A choice shown as a card: outlined in the accent when it's the one picked.
pub fn choice(on: bool) -> impl Fn(Status) -> Look {
    move |status| {
        let c = colors();
        let background = match status {
            Status::Hovered | Status::Pressed => mix(c.surface, c.text, 0.05),
            _ => c.surface,
        };
        let look = plain(Some(background), c.text, 14.0);
        if on {
            look.border(2.0, c.accent)
        } else {
            look.border(1.0, c.line)
        }
    }
}

/// A wide card on a surface, as the continue-reading cards are.
pub fn tile(status: Status) -> Look {
    match status {
        Status::Hovered | Status::Pressed => plain(Some(colors().raised), colors().text, 12.0),
        _ => plain(Some(colors().surface), colors().text, 12.0),
    }
}

/// A page thumbnail: outlined in the series' color when it's on screen.
pub fn thumb(on: bool, accent: Color) -> impl Fn(Status) -> Look {
    move |status| {
        let background = match status {
            Status::Hovered | Status::Pressed => Some(alpha(colors().text, 0.08)),
            _ => None,
        };
        let ink = if on { colors().text } else { colors().faint };
        let ring = if on { accent } else { Color::TRANSPARENT };
        plain(background, ink, 6.0).border(2.0, ring)
    }
}

/// The search field and other text inputs: how they look when `(focused, hovered)`.
pub fn search(focused: bool, hovered: bool) -> (Look, Ink) {
    let (background, border) = match (focused, hovered) {
        (true, _) => (alpha(colors().text, 0.12), alpha(colors().text, 0.5)),
        (false, true) => (alpha(colors().text, 0.12), Color::TRANSPARENT),
        _ if glass() => (alpha(colors().text, 0.08), alpha(colors().text, 0.1)),
        _ => (alpha(colors().text, 0.08), Color::TRANSPARENT),
    };
    (Look::fill(background, 100.0).border(1.0, border), ink())
}

/// A text field in a form: [`search`]'s colors with squarer corners.
pub fn field(focused: bool, hovered: bool) -> (Look, Ink) {
    let (mut look, ink) = search(focused, hovered);
    look.radius = 8.0;
    (look, ink)
}

fn ink() -> Ink {
    Ink {
        value: colors().text,
        placeholder: colors().faint,
        selection: alpha(colors().accent, 0.4),
        caret: colors().text,
    }
}

/// A pick list's field when `open` (or hovered). An `action` one sits among buttons: a pill,
/// its label as bright as theirs.
pub fn picker(open: bool, action: bool) -> Look {
    let a = if open { 0.16 } else { 0.1 };
    plain(
        Some(alpha(colors().text, a)),
        colors().text,
        if action { 100.0 } else { 8.0 },
    )
}

pub fn menu() -> Look {
    Look::fill(colors().raised, 10.0)
        .border(1.0, colors().line)
        .shadow(Shadow {
            color: alpha(Color::BLACK, 0.5),
            offset: 10.0,
            blur: 30.0,
        })
}

pub fn fill(c: Color, r: f32) -> Look {
    Look::fill(c, r)
}

static GLASS: AtomicBool = AtomicBool::new(false);

/// Whether the window shows Liquid Glass where hon paints see-through.
pub fn glass() -> bool {
    GLASS.load(Ordering::Relaxed)
}

pub fn set_glass(on: bool) {
    GLASS.store(on, Ordering::Relaxed);
}

/// How much of the sidebar's color sits over the glass.
const GLASS_TINT: f32 = 0.2;

/// How much of the page's color sits over the glass.
const PAGE_TINT: f32 = 0.2;

/// The top bar's buttons: on glass, a faint pill like Finder's toolbar items.
pub fn bar_icon(status: Status) -> Look {
    let style = round_icon(false)(status);
    if !glass() || status != Status::Active {
        return style;
    }
    Look {
        background: Some(alpha(colors().text, 0.08).into()),
        ..style
    }
    .border(1.0, alpha(colors().text, 0.1))
}

/// The page's color: over glass, a tint of it, so the glass shows through the whole window.
fn page_alpha() -> f32 {
    if glass() { PAGE_TINT } else { 1.0 }
}

pub fn page() -> Look {
    Look::fill(alpha(colors().bg, page_alpha()), 0.0)
}

pub fn sidebar() -> Look {
    let deep = colors().deep;
    Look::fill(
        if glass() {
            alpha(deep, GLASS_TINT)
        } else {
            deep
        },
        0.0,
    )
}

/// A series' color as a backdrop, for when there's no artwork to show.
pub fn wash(cover: Option<Color>) -> Look {
    rounded_wash(cover, 0.0)
}

/// [`wash`], with rounded corners.
pub fn rounded_wash(cover: Option<Color>, r: f32) -> Look {
    let c = deep(cover);
    Look {
        background: Some(gradient(
            54.0,
            (0.0, mix(c, Color::BLACK, 0.2)),
            (1.0, mix(c, Color::WHITE, 0.12)),
        )),
        radius: r,
        ..Look::default()
    }
}

/// Fades artwork into the background: clear at the top, solid at the bottom. Four stops,
/// drawn as three bands stacked top to bottom with each band's share of the height.
pub fn fade_down() -> [(f32, Look); 3] {
    let bg = colors().bg;
    let band = |from: f32, to: f32| Look {
        background: Some(gradient(
            180.0,
            (0.0, alpha(bg, from)),
            (1.0, alpha(bg, to)),
        )),
        ..Look::default()
    };
    [
        (0.45, band(0.25, 0.55)),
        (0.40, band(0.55, 0.94)),
        (0.15, band(0.94, 1.0)),
    ]
}

/// Under faded artwork over glass: solid at the top, clear at the bottom, so the
/// artwork's solid edge melts into the page's tint.
pub fn fade_out() -> Look {
    let bg = colors().bg;
    Look {
        background: Some(gradient(180.0, (0.0, bg), (1.0, alpha(bg, 0.0)))),
        ..Look::default()
    }
}

/// Darkens artwork's left side, where the title sits. Two bands, left to right.
pub fn fade_side() -> [(f32, Look); 2] {
    let bg = colors().bg;
    let band = |from: f32, to: f32| Look {
        background: Some(gradient(90.0, (0.0, alpha(bg, from)), (1.0, alpha(bg, to)))),
        ..Look::default()
    };
    [(0.55, band(0.7, 0.25)), (0.45, band(0.25, 0.0))]
}

/// Lifts a cover off the page.
pub fn shadow(r: f32) -> Look {
    Look {
        radius: r,
        ..Look::default()
    }
    .shadow(Shadow {
        color: alpha(Color::BLACK, 0.6),
        offset: 12.0,
        blur: 32.0,
    })
}

/// The magnifying glass's rim, in the series' color.
pub fn lens(accent: Color) -> Look {
    Look::fill(accent, 200.0).shadow(Shadow {
        color: alpha(Color::BLACK, 0.6),
        offset: 10.0,
        blur: 28.0,
    })
}

/// A small label in its color; `solid` fills it.
pub fn badge(c: Color, solid: bool) -> Look {
    let look = Look::fill(if solid { c } else { alpha(c, 0.14) }, 6.0);
    look.text(if solid { on(c) } else { c })
}

/// Floating panels: notes and the shortcuts sheet.
pub fn floating() -> Look {
    Look::fill(colors().raised, 12.0)
        .border(1.0, colors().line)
        .shadow(Shadow {
            color: alpha(Color::BLACK, 0.5),
            offset: 12.0,
            blur: 36.0,
        })
        .text(colors().text)
}

pub fn tooltip() -> Look {
    Look::fill(mix(colors().raised, colors().text, 0.06), 6.0).text(colors().text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lucide's own file says every icon starts at 0, which draws them too far left. hon's
    /// copy has the real numbers in `hmtx`; a newer file needs the same.
    #[test]
    fn the_icon_font_says_where_its_icons_start() {
        let font = include_bytes!("../../assets/icons/lucide.ttf");
        let face = ttf_parser::Face::parse(font, 0).unwrap();
        for id in (0..face.number_of_glyphs()).map(ttf_parser::GlyphId) {
            let Some(bounds) = face.glyph_bounding_box(id) else {
                continue;
            };
            let bearing = face.glyph_hor_side_bearing(id).unwrap();
            assert!(
                (bearing - bounds.x_min).abs() <= 1,
                "{id:?} starts at {}, but the font says {bearing}",
                bounds.x_min
            );
        }
    }

    fn lum(c: Color) -> f32 {
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }

    #[test]
    fn a_series_color_is_bright_for_marks_and_deep_for_backdrops() {
        let navy = Some(color::color!(0x10204a));
        assert!(lum(vivid(navy)) > 0.4, "readable on the dark background");
        assert!(lum(deep(navy)) < 0.3, "white text reads on it");
        let gray = Some(color::color!(0x8a8a8a));
        assert_eq!(vivid(gray), colors().accent, "no hue to take");
        assert_eq!(vivid(None), colors().accent);
    }
}
