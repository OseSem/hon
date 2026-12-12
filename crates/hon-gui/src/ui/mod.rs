//! hon's widgets, built on gpui's elements and styled from `theme::colors()`.
//!
//! They know nothing of `Message`: an event handler is a [`Handler`], a closure the app
//! makes with `crate::send(Message::…)`. So a view reads
//!
//! ```ignore
//! ui::button("open", theme::primary, Some(send(Message::Continue)))
//!     .px(px(22.)).py(px(11.))
//!     .child(ui::text("Continue", 15., theme::BOLD))
//! ```
//!
//! Widgets with state of their own (a text input's caret, a dropdown being open) keep it in
//! gpui's keyed element state, so a view stays a plain function of the app's state.

use std::rc::Rc;

use gpui::{App, Window};

pub mod button;
pub mod dropdown;
pub mod image;
pub mod input;
pub mod keyboard;
pub mod list;
pub mod scroll;
pub mod slider;
pub mod style;
pub mod text;
pub mod toggle;
pub mod tooltip;

pub use button::button;
pub use dropdown::dropdown;
pub use image::{Picture, picture};
pub use input::text_input;
pub use list::rows;
pub use scroll::scrollable;
pub use slider::slider;
pub use style::{Look, Status};
pub use text::{icon, text};
pub use toggle::toggle;
pub use tooltip::tip;

/// Marks a left press on `e` as taken, so a window drag area under it lets it be: gpui
/// hands the press to every element under the pointer, innermost first.
pub fn claim_press<E: gpui::InteractiveElement>(e: E) -> E {
    e.on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
        window.prevent_default()
    })
}

/// What an element does when used.
pub type Handler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A handler that's handed a value, as a text input's new text.
pub type ValueHandler<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;
