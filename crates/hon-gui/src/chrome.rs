//! The window's frame, where the desktop leaves it to the app. GNOME on Wayland draws no
//! frame around other apps' windows, so gpui hands hon a bare surface there: no edges to
//! resize by, no title bar and no buttons. Everywhere else (macOS, Windows, X11, KDE,
//! wlroots) the system draws the frame and [`frame`] adds nothing.
//!
//! What it draws follows gpui's `window_shadow` example: a see-through band around the
//! window for resizing and the shadow, a border, and a slim bar with the window's buttons.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, CursorStyle, Decorations, InteractiveElement, IntoElement, MouseButton,
    ParentElement, ResizeEdge, Styled, Window, div, px,
};

use crate::theme::{self, alpha, colors, icon};
use crate::ui::{self, Handler};

/// The see-through band around the window that takes resize presses and holds the shadow.
const INSET: f32 = 10.0;
const BAR_H: f32 = 34.0;

thread_local! {
    /// A press on the bar that may become a window move.
    static PRESSED: Cell<bool> = const { Cell::new(false) };
}

/// `content` in a frame of hon's own, when the desktop draws none.
pub fn frame(content: AnyElement, window: &mut Window) -> AnyElement {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return content;
    };
    let inset = px(INSET);
    window.set_client_inset(inset);
    let c = colors();
    let edges = [
        (ResizeEdge::Top, !tiling.top),
        (ResizeEdge::Bottom, !tiling.bottom),
        (ResizeEdge::Left, !tiling.left),
        (ResizeEdge::Right, !tiling.right),
        (ResizeEdge::TopLeft, !(tiling.top || tiling.left)),
        (ResizeEdge::TopRight, !(tiling.top || tiling.right)),
        (ResizeEdge::BottomLeft, !(tiling.bottom || tiling.left)),
        (ResizeEdge::BottomRight, !(tiling.bottom || tiling.right)),
    ];
    let inner = div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .border_color(alpha(c.text, 0.18))
        .when(!tiling.top, |d| d.border_t_1())
        .when(!tiling.bottom, |d| d.border_b_1())
        .when(!tiling.left, |d| d.border_l_1())
        .when(!tiling.right, |d| d.border_r_1())
        .when(!tiling.is_tiled(), |d| {
            d.shadow(vec![
                gpui::BoxShadow::new(px(0.), px(0.), gpui::hsla(0., 0., 0., 0.4))
                    .blur_radius(inset / 2.),
            ])
        })
        .child(bar(window))
        .child(div().flex_1().min_h_0().w_full().child(content));
    div()
        .id("frame")
        .size_full()
        .relative()
        .when(!tiling.top, |d| d.pt(inset))
        .when(!tiling.bottom, |d| d.pb(inset))
        .when(!tiling.left, |d| d.pl(inset))
        .when(!tiling.right, |d| d.pr(inset))
        .child(inner)
        .children(
            edges
                .into_iter()
                .filter(|(_, free)| *free)
                .map(|(edge, _)| grip(edge)),
        )
        .into_any_element()
}

/// The strip or corner of the band that resizes by `edge`.
fn grip(edge: ResizeEdge) -> impl IntoElement {
    let inset = px(INSET);
    let d = div()
        .absolute()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(edge);
        });
    let d = match edge {
        ResizeEdge::Top => d.top_0().left(inset).right(inset).h(inset),
        ResizeEdge::Bottom => d.bottom_0().left(inset).right(inset).h(inset),
        ResizeEdge::Left => d.left_0().top(inset).bottom(inset).w(inset),
        ResizeEdge::Right => d.right_0().top(inset).bottom(inset).w(inset),
        ResizeEdge::TopLeft => d.top_0().left_0().size(inset),
        ResizeEdge::TopRight => d.top_0().right_0().size(inset),
        ResizeEdge::BottomLeft => d.bottom_0().left_0().size(inset),
        ResizeEdge::BottomRight => d.bottom_0().right_0().size(inset),
    };
    d.cursor(match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    })
}

/// The title bar: drag it to move the window, double-click it to maximise, right-click it
/// for the window menu; the buttons the desktop offers sit at its end.
fn bar(window: &Window) -> impl IntoElement {
    let controls = window.window_controls();
    let button = |id: &'static str, glyph: char, f: fn(&mut Window)| {
        let handler: Handler = Rc::new(move |window, _| f(window));
        ui::button(id, theme::round_icon(false), Some(handler))
            .p(px(6.))
            .child(ui::icon(glyph, 14.))
    };
    let zoom = if window.is_maximized() {
        icon::RESTORE
    } else {
        icon::MAXIMIZE
    };
    theme::sidebar()
        .on(div())
        .id("titlebar")
        .flex_none()
        .w_full()
        .h(px(BAR_H))
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(6.))
        .pr(px(8.))
        .on_mouse_down(MouseButton::Left, |e, window, _| {
            if window.default_prevented() {
                return;
            }
            if e.click_count >= 2 {
                PRESSED.set(false);
                window.zoom_window();
            } else {
                PRESSED.set(true);
            }
        })
        .on_mouse_move(|e, window, _| {
            if PRESSED.get() && e.pressed_button == Some(MouseButton::Left) {
                PRESSED.set(false);
                window.start_window_move();
            }
        })
        .on_mouse_up(MouseButton::Left, |_, _, _| PRESSED.set(false))
        .on_mouse_down(MouseButton::Right, |e, window, _| {
            window.show_window_menu(e.position)
        })
        .when(controls.minimize, |d| {
            d.child(button("minimize", icon::MINUS, |w| w.minimize_window()))
        })
        .when(controls.maximize, |d| {
            d.child(button("maximize", zoom, |w| w.zoom_window()))
        })
        .child(button("close", icon::CLOSE, |w| w.remove_window()))
}
