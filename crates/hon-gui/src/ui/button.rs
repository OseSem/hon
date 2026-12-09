//! A button: a box that looks like `style(status)` and calls its handler when clicked. With
//! no handler it's disabled and looks like `style(Status::Disabled)`.
//!
//! It's a gpui `Stateful<Div>`, so lay it out and fill it as any div:
//!
//! ```ignore
//! ui::button(("tab", id), theme::nav(active), Some(send(Message::SelectTab(Some(id)))))
//!     .px(px(14.)).py(px(10.)).gap(px(14.))
//!     .child(ui::icon(theme::icon::HOME, 18.))
//!     .child(ui::text("Home", 14., theme::SEMI))
//! ```

use gpui::{
    Div, ElementId, InteractiveElement, MouseButton, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div,
};

use super::{Handler, Look, Status};

pub fn button(
    id: impl Into<ElementId>,
    style: impl Fn(Status) -> Look,
    on_press: Option<Handler>,
) -> Stateful<Div> {
    let base = div().id(id).flex().flex_row().items_center().flex_none();
    let Some(on_press) = on_press else {
        return style(Status::Disabled).on(base);
    };
    let hovered = style(Status::Hovered);
    let pressed = style(Status::Pressed);
    super::claim_press(style(Status::Active).on(base))
        .cursor_pointer()
        .hover(move |s| hovered.on(s))
        .active(move |s| pressed.on(s))
        .on_click(move |_, window, cx| on_press(window, cx))
}

/// Calls `handler` on a middle click, as closing a tab does.
pub fn on_middle_click(e: Stateful<Div>, handler: Handler) -> Stateful<Div> {
    e.on_mouse_down(MouseButton::Middle, move |_, window, cx| {
        handler(window, cx)
    })
}

/// A button that's only its content, as an icon in a bar.
pub fn bare(
    id: impl Into<ElementId>,
    child: impl gpui::IntoElement,
    on_press: Handler,
) -> Stateful<Div> {
    super::claim_press(div().id(id))
        .cursor_pointer()
        .child(child)
        .on_click(move |_, window, cx| on_press(window, cx))
}
