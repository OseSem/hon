//! A scrollable box with a visible scrollbar, reachable by id from `update`:
//!
//! ```ignore
//! ui::scrollable("home", content).size_full()          // in a view
//! task::widget::scroll_to("home", AbsoluteOffset { x: 0., y: 0. })  // in update
//! ```
//!
//! `.on_scroll(handler)` hears where the content is scrolled to (its top, in points) after
//! each wheel turn or scrollbar drag. `.horizontal()` scrolls sideways; `.bar(0.)` hides the
//! scrollbar.
//!
//! Each id has one gpui `ScrollHandle` for the life of the app, so a scrollable keeps its
//! place across frames and a `scroll_to` sent before it's drawn still lands.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{
    AnyElement, App, Div, EntityId, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, RenderOnce, ScrollHandle, SharedString, StatefulInteractiveElement, StyleRefinement,
    Styled, Window, div, point, px,
};

use super::ValueHandler;
use crate::theme::{self, alpha};

struct Entry {
    handle: ScrollHandle,
    /// The view that draws it, notified when it's scrolled from `update`.
    view: Option<EntityId>,
}

thread_local! {
    static HANDLES: RefCell<HashMap<String, Entry>> = RefCell::new(HashMap::new());
}

/// The scroll handle for `id`, made on first use.
pub fn handle(id: &str) -> ScrollHandle {
    HANDLES.with_borrow_mut(|h| {
        h.entry(id.to_string())
            .or_insert_with(|| Entry {
                handle: ScrollHandle::new(),
                view: None,
            })
            .handle
            .clone()
    })
}

/// Hands `id` a handle of its own, as a `uniform_list`'s, so `scroll_to` reaches it.
pub fn adopt(id: &str, handle: ScrollHandle, view: EntityId) {
    HANDLES.with_borrow_mut(|h| {
        h.insert(
            id.to_string(),
            Entry {
                handle,
                view: Some(view),
            },
        );
    });
}

fn seen(id: &str, view: EntityId) {
    HANDLES.with_borrow_mut(|h| {
        if let Some(e) = h.get_mut(id) {
            e.view = Some(view);
        }
    });
}

/// Drops every `page:…` scroll position, so the next screen starts at its top, as a
/// new screen did under iced.
pub fn forget_pages() {
    HANDLES.with_borrow_mut(|h| h.retain(|id, _| !id.starts_with("page:")));
}

/// Whether `id` keeps a place: false before it's first drawn, and for a page forgotten.
pub fn known(id: &str) -> bool {
    HANDLES.with_borrow(|h| h.contains_key(id))
}

/// How far `id` is scrolled: right and down, in points.
pub fn offset(id: &str) -> (f32, f32) {
    let o = handle(id).offset();
    (-f32::from(o.x), -f32::from(o.y))
}

/// Scrolls `id` so `(x, y)` is at its top left.
pub fn scroll_to(id: &str, x: f32, y: f32, cx: &mut App) {
    let h = handle(id);
    h.set_offset(point(px(-x.max(0.0)), px(-y.max(0.0))));
    notify(id, cx);
}

/// Scrolls `id` by `(dx, dy)`, keeping inside its content as last laid out.
pub fn scroll_by(id: &str, dx: f32, dy: f32, cx: &mut App) {
    let h = handle(id);
    let max = h.max_offset();
    let o = h.offset();
    let x = (-f32::from(o.x) + dx).clamp(0.0, f32::from(max.x).max(0.0));
    let y = (-f32::from(o.y) + dy).clamp(0.0, f32::from(max.y).max(0.0));
    h.set_offset(point(px(-x), px(-y)));
    notify(id, cx);
}

fn notify(id: &str, cx: &mut App) {
    let view = HANDLES.with_borrow(|h| h.get(id).and_then(|e| e.view));
    if let Some(view) = view {
        cx.notify(view);
    }
}

#[derive(IntoElement)]
pub struct Scrollable {
    id: SharedString,
    outer: Div,
    content: AnyElement,
    horizontal: bool,
    bar: f32,
    on_scroll: Option<ValueHandler<f32>>,
}

pub fn scrollable(id: impl Into<SharedString>, content: impl IntoElement) -> Scrollable {
    Scrollable {
        id: id.into(),
        outer: div(),
        content: content.into_any_element(),
        horizontal: false,
        bar: 10.0,
        on_scroll: None,
    }
}

impl Scrollable {
    pub fn horizontal(mut self) -> Self {
        self.horizontal = true;
        self
    }

    /// The scrollbar's width; 0 hides it.
    pub fn bar(mut self, width: f32) -> Self {
        self.bar = width;
        self
    }

    pub fn on_scroll(mut self, handler: ValueHandler<f32>) -> Self {
        self.on_scroll = Some(handler);
        self
    }
}

impl Styled for Scrollable {
    fn style(&mut self) -> &mut StyleRefinement {
        self.outer.style()
    }
}

#[derive(Clone, Copy, Default)]
struct Drag {
    from: Option<(Pixels, Pixels)>,
}

impl RenderOnce for Scrollable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.to_string();
        let handle = handle(&id);
        seen(&id, window.current_view());
        let report = self.on_scroll.clone().map(|on_scroll| {
            let handle = handle.clone();
            let horizontal = self.horizontal;
            move |window: &mut Window, cx: &mut App| {
                let o = handle.offset();
                let at = -f32::from(if horizontal { o.x } else { o.y });
                on_scroll(at, window, cx);
            }
        });

        let inner = div().id(self.id.clone()).size_full().track_scroll(&handle);
        let inner = if self.horizontal {
            inner.overflow_x_scroll()
        } else {
            inner.overflow_y_scroll()
        };
        let inner = match report.clone() {
            Some(report) => inner.on_scroll(move |_, window, cx| {
                let report = report.clone();
                window.defer(cx, move |window, cx| report(window, cx));
            }),
            None => inner,
        }
        .child(self.content);

        let mut outer = self.outer.relative().overflow_hidden().child(inner);
        if self.bar <= 0.0 || self.horizontal {
            return outer;
        }

        let bounds = handle.bounds();
        let max = f32::from(handle.max_offset().y);
        let view = f32::from(bounds.size.height);
        if max <= 0.5 || view <= 0.0 {
            return outer;
        }
        let thumb = (view * view / (view + max)).max(24.0).min(view);
        let at = (-f32::from(handle.offset().y) / max).clamp(0.0, 1.0);
        let top = at * (view - thumb);

        let drag = window.use_keyed_state(
            SharedString::from(format!("{}-drag", self.id)),
            cx,
            |_, _| Drag::default(),
        );
        let dragging = drag.read(cx).from.is_some();
        let c = theme::colors();
        let rest = alpha(c.text, if dragging { 0.4 } else { 0.16 });
        let lit = alpha(c.text, 0.4);
        let on_down = {
            let drag = drag.clone();
            let handle = handle.clone();
            move |e: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| {
                let start = handle.offset().y;
                drag.update(cx, |d, cx| {
                    d.from = Some((e.position.y, start));
                    cx.notify();
                });
                cx.stop_propagation();
            }
        };
        let on_move = {
            let drag = drag.clone();
            let handle = handle.clone();
            let report = report.clone();
            move |e: &gpui::MouseMoveEvent, window: &mut Window, cx: &mut App| {
                let Some((y0, o0)) = drag.read(cx).from else {
                    return;
                };
                if e.pressed_button != Some(MouseButton::Left) {
                    drag.update(cx, |d, cx| {
                        d.from = None;
                        cx.notify();
                    });
                    return;
                }
                let travel = (view - thumb).max(1.0);
                let moved = f32::from(e.position.y - y0) / travel * max;
                let y = (-f32::from(o0) + moved).clamp(0.0, max);
                handle.set_offset(point(handle.offset().x, px(-y)));
                drag.update(cx, |_, cx| cx.notify());
                window.refresh();
                if let Some(report) = &report {
                    report(window, cx);
                }
            }
        };
        let on_up = {
            let drag = drag.clone();
            move |_: &gpui::MouseUpEvent, _: &mut Window, cx: &mut App| {
                drag.update(cx, |d, cx| {
                    if d.from.take().is_some() {
                        cx.notify();
                    }
                });
            }
        };
        outer = outer
            .on_mouse_move(on_move)
            .on_mouse_up(MouseButton::Left, on_up.clone())
            .on_mouse_up_out(MouseButton::Left, on_up)
            .child(
                div()
                    .id(SharedString::from(format!("{}-bar", self.id)))
                    .absolute()
                    .top(px(top))
                    .right(px(0.))
                    .w(px(self.bar))
                    .h(px(thumb))
                    .rounded(px(4.))
                    .bg(rest)
                    .hover(move |s| s.bg(lit))
                    .on_mouse_down(MouseButton::Left, on_down),
            );
        outer
    }
}
