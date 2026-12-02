//! hon's look: near-black with one loud yellow, artwork doing the rest. Each series brings
//! its own color, taken from its cover, to its page and to the reader. All text is Figtree;
//! icons are Lucide.

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use iced::border::Radius;
use iced::font::{Family, Weight};
use iced::widget::{
    Text, TextInput, button, container, overlay, pick_list, scrollable, slider, stack, text,
    text_input, toggler,
};
use iced::{Background, Border, Color, Font, Gradient, Shadow, Theme, Vector, gradient};

pub(crate) mod palette;
pub mod source;
pub mod watch;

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

pub const FONTS: [&[u8]; 7] = [
    include_bytes!("../../assets/fonts/Figtree-Regular.ttf"),
    include_bytes!("../../assets/fonts/Figtree-Medium.ttf"),
    include_bytes!("../../assets/fonts/Figtree-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/Figtree-Bold.ttf"),
    include_bytes!("../../assets/fonts/Figtree-ExtraBold.ttf"),
    include_bytes!("../../assets/fonts/Figtree-Black.ttf"),
    include_bytes!("../../assets/icons/lucide.ttf"),
];

const fn figtree(weight: Weight) -> Font {
    Font {
        family: Family::Name("Figtree"),
        weight,
        ..Font::DEFAULT
    }
}

pub const BODY: Font = figtree(Weight::Medium);
pub const SEMI: Font = figtree(Weight::Semibold);
pub const BOLD: Font = figtree(Weight::Bold);
pub const HEAVY: Font = figtree(Weight::ExtraBold);
pub const BLACK: Font = figtree(Weight::Black);
pub const ICONS: Font = Font::with_name("lucide");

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
}

/// A search field with an x at its end that empties it, while there's anything to empty.
pub fn clearable<'a, M: Clone + 'a>(
    input: TextInput<'a, M>,
    filled: bool,
    clear: M,
) -> iced::Element<'a, M> {
    // Room for the x always, so the text doesn't shift when it shows.
    let input = input.padding(iced::Padding {
        top: 9.0,
        right: 40.0,
        bottom: 9.0,
        left: 16.0,
    });
    // The same widget tree either way: swapping a bare input for a stack drops the
    // input's state, focus included, so the next key would go nowhere.
    let x: iced::Element<'a, M> = if filled {
        button(icon(icon::CLOSE, 13.0))
            .on_press(clear)
            .padding(6)
            .style(round_icon(false))
            .into()
    } else {
        iced::widget::space().into()
    };
    stack![
        input,
        container(x)
            .align_right(iced::Length::Fill)
            .center_y(iced::Length::Fill)
            .padding([0, 8]),
    ]
    .into()
}

pub fn icon<'a>(glyph: char, size: f32) -> Text<'a> {
    text(glyph.to_string())
        .font(ICONS)
        .size(size)
        .line_height(1.0)
}

pub fn theme() -> Theme {
    let c = colors();
    Theme::custom(
        "hon",
        iced::theme::Palette {
            background: c.bg,
            text: c.text,
            primary: c.accent,
            success: c.success,
            warning: c.accent,
            danger: c.danger,
        },
    )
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

fn round(r: f32) -> Border {
    Border {
        radius: Radius::from(r),
        ..Border::default()
    }
}

fn outline(c: Color, r: f32) -> Border {
    Border {
        color: c,
        width: 1.0,
        radius: Radius::from(r),
    }
}

fn plain(background: Option<Color>, text_color: Color, border: Border) -> button::Style {
    button::Style {
        background: background.map(Background::Color),
        text_color,
        border,
        shadow: Shadow::default(),
        snap: true,
    }
}

/// The one thing to do on a screen: a yellow pill.
pub fn primary(_: &Theme, status: button::Status) -> button::Style {
    let background = match status {
        button::Status::Hovered => lift(colors().accent),
        button::Status::Pressed => press(colors().accent),
        button::Status::Disabled => colors().raised,
        button::Status::Active => colors().accent,
    };
    let ink = if status == button::Status::Disabled {
        colors().faint
    } else {
        colors().on_accent
    };
    plain(Some(background), ink, round(100.0))
}

/// Other actions beside it: a frosted pill.
pub fn secondary(_: &Theme, status: button::Status) -> button::Style {
    let a = match status {
        button::Status::Hovered => 0.2,
        button::Status::Pressed => 0.26,
        _ => 0.12,
    };
    plain(Some(alpha(colors().text, a)), colors().text, round(100.0))
}

/// Quiet actions: text that lights up on hover.
pub fn ghost(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Hovered => {
            plain(Some(alpha(colors().text, 0.08)), colors().text, round(8.0))
        }
        button::Status::Pressed => {
            plain(Some(alpha(colors().text, 0.14)), colors().text, round(8.0))
        }
        button::Status::Disabled => plain(None, alpha(colors().faint, 0.6), round(8.0)),
        button::Status::Active => plain(None, colors().muted, round(8.0)),
    }
}

/// A round icon button; `on` fills it with the accent.
pub fn round_icon(on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        if on {
            return plain(Some(colors().accent), colors().on_accent, round(100.0));
        }
        match status {
            button::Status::Hovered => plain(
                Some(alpha(colors().text, 0.12)),
                colors().text,
                round(100.0),
            ),
            button::Status::Pressed => plain(
                Some(alpha(colors().text, 0.18)),
                colors().text,
                round(100.0),
            ),
            button::Status::Disabled => plain(None, alpha(colors().faint, 0.5), round(100.0)),
            button::Status::Active => plain(None, colors().muted, round(100.0)),
        }
    }
}

/// One choice in a segmented control.
pub fn segment(on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| match (on, status) {
        (true, _) => plain(Some(alpha(colors().text, 0.16)), colors().text, round(7.0)),
        (false, button::Status::Hovered | button::Status::Pressed) => {
            plain(Some(alpha(colors().text, 0.06)), colors().text, round(7.0))
        }
        _ => plain(None, colors().muted, round(7.0)),
    }
}

/// An on/off switch: yellow when on.
pub fn switch(_: &Theme, status: toggler::Status) -> toggler::Style {
    let (on, hovered) = match status {
        toggler::Status::Active { is_toggled } => (is_toggled, false),
        toggler::Status::Hovered { is_toggled } => (is_toggled, true),
        toggler::Status::Disabled { is_toggled } => (is_toggled, false),
    };
    let track = match (on, hovered) {
        (true, false) => colors().accent,
        (true, true) => lift(colors().accent),
        (false, false) => alpha(colors().text, 0.16),
        (false, true) => alpha(colors().text, 0.24),
    };
    toggler::Style {
        background: track.into(),
        background_border_width: 0.0,
        background_border_color: Color::TRANSPARENT,
        foreground: if on {
            colors().on_accent
        } else {
            colors().text
        }
        .into(),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: None,
        border_radius: None,
        padding_ratio: 0.14,
    }
}

/// A key, as the keyboard settings show it.
pub fn keycap(_: &Theme) -> container::Style {
    container::Style {
        background: Some(colors().raised.into()),
        border: Border {
            color: colors().line,
            width: 1.0,
            radius: Radius::from(6.0),
        },
        ..container::Style::default()
    }
}

/// The track a segmented control sits in.
pub fn segments(_: &Theme) -> container::Style {
    container::Style {
        background: Some(alpha(colors().text, 0.06).into()),
        border: round(9.0),
        ..container::Style::default()
    }
}

/// A filter tab: a pill, white when chosen.
pub fn tab(on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| match (on, status) {
        (true, _) => plain(Some(colors().text), colors().bg, round(100.0)),
        (false, button::Status::Hovered | button::Status::Pressed) => plain(
            Some(alpha(colors().text, 0.16)),
            colors().text,
            round(100.0),
        ),
        _ => plain(
            Some(alpha(colors().text, 0.08)),
            colors().text,
            round(100.0),
        ),
    }
}

/// A sidebar entry.
pub fn nav(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| match (active, status) {
        (true, _) => plain(Some(alpha(colors().text, 0.1)), colors().text, round(8.0)),
        (false, button::Status::Hovered | button::Status::Pressed) => {
            plain(Some(alpha(colors().text, 0.05)), colors().text, round(8.0))
        }
        _ => plain(None, colors().muted, round(8.0)),
    }
}

/// A row in a list: invisible until hovered.
pub fn row(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Hovered => {
            plain(Some(alpha(colors().text, 0.06)), colors().text, round(8.0))
        }
        button::Status::Pressed => {
            plain(Some(alpha(colors().text, 0.1)), colors().text, round(8.0))
        }
        _ => plain(None, colors().text, round(8.0)),
    }
}

/// A cover card: a plate appears under it on hover.
pub fn card(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Hovered | button::Status::Pressed => {
            plain(Some(alpha(colors().text, 0.07)), colors().text, round(12.0))
        }
        _ => plain(None, colors().text, round(12.0)),
    }
}

/// A choice shown as a card: outlined in the accent when it's the one picked.
pub fn choice(on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let c = colors();
        let background = match status {
            button::Status::Hovered | button::Status::Pressed => mix(c.surface, c.text, 0.05),
            _ => c.surface,
        };
        let border = if on {
            Border {
                color: c.accent,
                width: 2.0,
                radius: Radius::from(14.0),
            }
        } else {
            outline(c.line, 14.0)
        };
        plain(Some(background), c.text, border)
    }
}

/// A wide card on a surface, as the continue-reading cards are.
pub fn tile(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Hovered | button::Status::Pressed => {
            plain(Some(colors().raised), colors().text, round(12.0))
        }
        _ => plain(Some(colors().surface), colors().text, round(12.0)),
    }
}

/// A page thumbnail: outlined in the series' color when it's on screen.
pub fn thumb(on: bool, accent: Color) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| button::Style {
        background: match status {
            button::Status::Hovered | button::Status::Pressed => {
                Some(alpha(colors().text, 0.08).into())
            }
            _ => None,
        },
        text_color: if on { colors().text } else { colors().faint },
        border: Border {
            color: if on { accent } else { Color::TRANSPARENT },
            width: 2.0,
            radius: Radius::from(6.0),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// The page slider: the read part in the series' color.
pub fn seek(accent: Color) -> impl Fn(&Theme, slider::Status) -> slider::Style {
    move |_, status| {
        let size = if status == slider::Status::Active {
            6.0
        } else {
            8.0
        };
        slider::Style {
            rail: slider::Rail {
                backgrounds: (accent.into(), alpha(colors().text, 0.14).into()),
                width: 4.0,
                border: round(2.0),
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Circle { radius: size },
                background: colors().text.into(),
                border_width: 0.0,
                border_color: Color::TRANSPARENT,
            },
        }
    }
}

pub fn search(_: &Theme, status: text_input::Status) -> text_input::Style {
    let (background, border) = match status {
        text_input::Status::Focused { .. } => {
            (alpha(colors().text, 0.12), alpha(colors().text, 0.5))
        }
        text_input::Status::Hovered => (alpha(colors().text, 0.12), Color::TRANSPARENT),
        _ if glass() => (alpha(colors().text, 0.08), alpha(colors().text, 0.1)),
        _ => (alpha(colors().text, 0.08), Color::TRANSPARENT),
    };
    text_input::Style {
        background: background.into(),
        border: outline(border, 100.0),
        icon: colors().muted,
        placeholder: colors().faint,
        value: colors().text,
        selection: alpha(colors().accent, 0.4),
    }
}

/// A menu that acts, as the Download one on a series' page: a pill like the buttons
/// beside it, its label as bright as theirs.
pub fn action_picker(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    pick_list::Style {
        placeholder_color: colors().text,
        handle_color: colors().text,
        border: round(100.0),
        ..picker(theme, status)
    }
}

pub fn picker(_: &Theme, status: pick_list::Status) -> pick_list::Style {
    let a = match status {
        pick_list::Status::Hovered | pick_list::Status::Opened { .. } => 0.16,
        _ => 0.1,
    };
    pick_list::Style {
        text_color: colors().text,
        placeholder_color: colors().faint,
        handle_color: colors().muted,
        background: alpha(colors().text, a).into(),
        border: round(8.0),
    }
}

pub fn menu(_: &Theme) -> overlay::menu::Style {
    overlay::menu::Style {
        background: colors().raised.into(),
        border: outline(colors().line, 10.0),
        text_color: colors().text,
        selected_text_color: colors().on_accent,
        selected_background: colors().accent.into(),
        shadow: Shadow {
            color: alpha(Color::BLACK, 0.5),
            offset: Vector::new(0.0, 10.0),
            blur_radius: 30.0,
        },
    }
}

pub fn scroll(_: &Theme, status: scrollable::Status) -> scrollable::Style {
    let hovered = matches!(
        status,
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        } | scrollable::Status::Hovered {
            is_horizontal_scrollbar_hovered: true,
            ..
        } | scrollable::Status::Dragged { .. }
    );
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: alpha(colors().text, if hovered { 0.4 } else { 0.16 }).into(),
            border: round(4.0),
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: colors().raised.into(),
            border: round(12.0),
            shadow: Shadow::default(),
            icon: colors().text,
        },
    }
}

pub fn fill(c: Color, r: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(c.into()),
        border: round(r),
        ..container::Style::default()
    }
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
pub fn bar_icon(theme: &Theme, status: button::Status) -> button::Style {
    let style = round_icon(false)(theme, status);
    if !glass() || status != button::Status::Active {
        return style;
    }
    button::Style {
        background: Some(alpha(colors().text, 0.08).into()),
        border: outline(alpha(colors().text, 0.1), 100.0),
        ..style
    }
}

/// The page's color: over glass, a tint of it, so the glass shows through the whole window.
fn page_alpha() -> f32 {
    if glass() { PAGE_TINT } else { 1.0 }
}

pub fn page(_: &Theme) -> container::Style {
    container::Style {
        background: Some(alpha(colors().bg, page_alpha()).into()),
        ..container::Style::default()
    }
}

pub fn sidebar(_: &Theme) -> container::Style {
    container::Style {
        background: Some(if glass() {
            alpha(colors().deep, GLASS_TINT).into()
        } else {
            colors().deep.into()
        }),
        ..container::Style::default()
    }
}

/// A series' color as a backdrop, for when there's no artwork to show.
pub fn wash(cover: Option<Color>) -> impl Fn(&Theme) -> container::Style {
    rounded_wash(cover, 0.0)
}

/// [`wash`], with rounded corners.
pub fn rounded_wash(cover: Option<Color>, r: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| {
        let c = deep(cover);
        let gradient = gradient::Linear::new(std::f32::consts::FRAC_PI_2 * 0.6)
            .add_stop(0.0, mix(c, Color::BLACK, 0.2))
            .add_stop(1.0, mix(c, Color::WHITE, 0.12));
        container::Style {
            background: Some(Background::Gradient(Gradient::Linear(gradient))),
            border: round(r),
            ..container::Style::default()
        }
    }
}

/// Fades artwork into the background: clear at the top, solid at the bottom.
pub fn fade_down(_: &Theme) -> container::Style {
    let gradient = gradient::Linear::new(std::f32::consts::PI)
        .add_stop(0.0, alpha(colors().bg, 0.25))
        .add_stop(0.45, alpha(colors().bg, 0.55))
        .add_stop(0.85, alpha(colors().bg, 0.94))
        .add_stop(1.0, colors().bg);
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(gradient))),
        ..container::Style::default()
    }
}

/// Under faded artwork over glass: solid at the top, clear at the bottom, so the
/// artwork's solid edge melts into the page's tint.
pub fn fade_out(_: &Theme) -> container::Style {
    let gradient = gradient::Linear::new(std::f32::consts::PI)
        .add_stop(0.0, colors().bg)
        .add_stop(1.0, alpha(colors().bg, 0.0));
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(gradient))),
        ..container::Style::default()
    }
}

/// Darkens artwork's left side, where the title sits.
pub fn fade_side(_: &Theme) -> container::Style {
    let gradient = gradient::Linear::new(std::f32::consts::FRAC_PI_2)
        .add_stop(0.0, alpha(colors().bg, 0.7))
        .add_stop(0.55, alpha(colors().bg, 0.25))
        .add_stop(1.0, alpha(colors().bg, 0.0));
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(gradient))),
        ..container::Style::default()
    }
}

/// Lifts a cover off the page.
pub fn shadow(r: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        border: round(r),
        shadow: Shadow {
            color: alpha(Color::BLACK, 0.6),
            offset: Vector::new(0.0, 12.0),
            blur_radius: 32.0,
        },
        ..container::Style::default()
    }
}

/// The magnifying glass's rim, in the series' color.
pub fn lens(accent: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(accent.into()),
        border: round(200.0),
        shadow: Shadow {
            color: alpha(Color::BLACK, 0.6),
            offset: Vector::new(0.0, 10.0),
            blur_radius: 28.0,
        },
        ..container::Style::default()
    }
}

/// A small label in its color; `solid` fills it.
pub fn badge(c: Color, solid: bool) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(if solid { c } else { alpha(c, 0.14) }.into()),
        border: round(6.0),
        text_color: Some(if solid { on(c) } else { c }),
        ..container::Style::default()
    }
}

/// Floating panels: notes and the shortcuts sheet.
pub fn floating(_: &Theme) -> container::Style {
    container::Style {
        background: Some(colors().raised.into()),
        border: outline(colors().line, 12.0),
        shadow: Shadow {
            color: alpha(Color::BLACK, 0.5),
            offset: Vector::new(0.0, 12.0),
            blur_radius: 36.0,
        },
        text_color: Some(colors().text),
        ..container::Style::default()
    }
}

pub fn tooltip(_: &Theme) -> container::Style {
    container::Style {
        background: Some(mix(colors().raised, colors().text, 0.06).into()),
        border: round(6.0),
        text_color: Some(colors().text),
        ..container::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use iced::color;

    use super::*;

    fn lum(c: Color) -> f32 {
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }

    #[test]
    fn a_series_color_is_bright_for_marks_and_deep_for_backdrops() {
        let navy = Some(color!(0x10204a));
        assert!(lum(vivid(navy)) > 0.4, "readable on the dark background");
        assert!(lum(deep(navy)) < 0.3, "white text reads on it");
        let gray = Some(color!(0x8a8a8a));
        assert_eq!(vivid(gray), colors().accent, "no hue to take");
        assert_eq!(vivid(None), colors().accent);
    }

    /// Typing the first letter shows the clear button and deleting the last hides it. The
    /// input must keep its focus through both, or the next key goes nowhere.
    #[test]
    fn a_clearable_input_keeps_focus_as_the_clear_button_comes_and_goes() {
        use iced::keyboard::{Key, key::Named};
        use iced::{Point, Size, mouse};
        use iced_test::core::renderer::Headless;
        use iced_test::runtime::user_interface::{Cache, UserInterface};
        use iced_test::simulator::{click, tap_key, typewrite};

        fn view(value: &str) -> iced::Element<'_, String> {
            clearable(
                text_input("Search", value).on_input(|s| s).width(300),
                !value.is_empty(),
                String::new(),
            )
        }

        let mut renderer = iced::futures::executor::block_on(iced::Renderer::new(
            Font::DEFAULT,
            iced::Pixels(14.0),
            None,
        ))
        .unwrap();
        let size = Size::new(400.0, 100.0);
        let mut value = String::new();
        let mut cache = Cache::default();
        let mut step = |value: &mut String, cache: &mut Cache, events: Vec<iced::Event>| {
            let mut ui =
                UserInterface::build(view(value), size, std::mem::take(cache), &mut renderer);
            let mut messages = Vec::new();
            let _ = ui.update(
                &events,
                mouse::Cursor::Available(Point::new(40.0, 15.0)),
                &mut renderer,
                &mut iced_test::core::clipboard::Null,
                &mut messages,
            );
            *cache = ui.into_cache();
            if let Some(m) = messages.pop() {
                *value = m;
            }
        };

        step(&mut value, &mut cache, click().collect());
        step(&mut value, &mut cache, typewrite("a").collect());
        assert_eq!(value, "a");
        step(&mut value, &mut cache, typewrite("b").collect());
        assert_eq!(value, "ab", "focus kept when the clear button appeared");
        step(
            &mut value,
            &mut cache,
            tap_key(Key::Named(Named::Backspace), None).collect(),
        );
        step(
            &mut value,
            &mut cache,
            tap_key(Key::Named(Named::Backspace), None).collect(),
        );
        assert_eq!(value, "");
        step(&mut value, &mut cache, typewrite("c").collect());
        assert_eq!(value, "c", "focus kept when the clear button went away");
    }
}
