//! A horizontal slider over `range`, calling its handler as it's pressed and dragged:
//!
//! ```ignore
//! ui::slider("seek", 0.0..=last as f32, page as f32, c.accent,
//!     Rc::new(move |v, w, cx| send(Message::Reader(id, Msg::Seek(v as u16)))(w, cx)))
//! ```
//!
//! The rail left of the handle takes `fill`; the handle grows while hovered.

use std::cell::Cell;
use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui::{
    App, Bounds, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    RenderOnce, Styled, Window, canvas, div, px,
};

use super::ValueHandler;
use crate::theme::{self, Color, alpha};

#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    range: RangeInclusive<f32>,
    value: f32,
    fill: Color,
    on_change: ValueHandler<f32>,
}

pub fn slider(
    id: impl Into<ElementId>,
    range: RangeInclusive<f32>,
    value: f32,
    fill: Color,
    on_change: ValueHandler<f32>,
) -> Slider {
    Slider {
        id: id.into(),
        range,
        value,
        fill,
        on_change,
    }
}

#[derive(Default)]
struct State {
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dragging: bool,
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| State::default());
        let bounds = state.read(cx).bounds.clone();
        let (lo, hi) = (*self.range.start(), *self.range.end());
        let span = (hi - lo).max(f32::EPSILON);
        let at = ((self.value - lo) / span).clamp(0.0, 1.0);
        let pick = {
            let bounds = bounds.clone();
            move |x: Pixels| {
                let b = bounds.get()?;
                let t =
                    (f32::from(x - b.left()) / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0);
                Some(lo + t * span)
            }
        };
        let c = theme::colors();
        let size = if state.read(cx).dragging { 8.0 } else { 6.0 };
        let on_change = self.on_change.clone();
        let down = {
            let pick = pick.clone();
            let state = state.clone();
            move |e: &gpui::MouseDownEvent, window: &mut Window, cx: &mut App| {
                state.update(cx, |s, cx| {
                    s.dragging = true;
                    cx.notify();
                });
                if let Some(v) = pick(e.position.x) {
                    on_change(v, window, cx);
                }
            }
        };
        let on_change = self.on_change.clone();
        let moved = {
            let state = state.clone();
            move |e: &gpui::MouseMoveEvent, window: &mut Window, cx: &mut App| {
                if !state.read(cx).dragging {
                    return;
                }
                if e.pressed_button != Some(MouseButton::Left) {
                    state.update(cx, |s, cx| {
                        s.dragging = false;
                        cx.notify();
                    });
                    return;
                }
                if let Some(v) = pick(e.position.x) {
                    on_change(v, window, cx);
                }
            }
        };
        let up = {
            let state = state.clone();
            move |_: &gpui::MouseUpEvent, _: &mut Window, cx: &mut App| {
                state.update(cx, |s, cx| {
                    if s.dragging {
                        s.dragging = false;
                        cx.notify();
                    }
                });
            }
        };
        div()
            .id(self.id)
            .relative()
            .h(px(20.))
            .w_full()
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                window.prevent_default();
                down(e, window, cx)
            })
            .on_mouse_move(moved)
            .on_mouse_up(MouseButton::Left, up.clone())
            .on_mouse_up_out(MouseButton::Left, up)
            .child(
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .h(px(4.))
                    .w_full()
                    .rounded(px(2.))
                    .bg(alpha(c.text, 0.14))
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(at))
                            .rounded(px(2.))
                            .bg(self.fill),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(gpui::relative(at))
                    .ml(px(-size))
                    .size(px(size * 2.0))
                    .rounded(px(size))
                    .bg(c.text),
            )
    }
}
