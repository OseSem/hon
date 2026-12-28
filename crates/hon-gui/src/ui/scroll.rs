//! A scrollable box with a visible scrollbar, reachable by id from `update`:
//!
//! ```ignore
//! ui::scrollable("home", content).size_full()          // in a view
//! task::widget::scroll_to("home", AbsoluteOffset { x: 0., y: 0. })  // in update
//! ```
//!
//! `.on_scroll(handler)` hears where the content is scrolled to (its top, in points) after
//! each wheel turn or scrollbar drag. `.horizontal()` scrolls sideways, without a
//! scrollbar. Lists that scroll on their own (`ui::rows`, gpui's `list`) draw the same
//! scrollbar with [`Bar`].
//!
//! Each id has one gpui `ScrollHandle` for the life of the app, so a scrollable keeps its
//! place across frames and a `scroll_to` sent before it's drawn still lands.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Div, EntityId, HitboxBehavior, InteractiveElement,
    IntoElement, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, RenderOnce, ScrollHandle, SharedString, StatefulInteractiveElement,
    StyleRefinement, Styled, Window, canvas, div, point, px, size,
};

use super::{Handler, ValueHandler};
use crate::theme::{self, alpha};

/// How wide a scrollbar is.
const BAR_W: f32 = 10.0;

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

/// Drops the scroll position of `id`, so it starts at its top when it's next drawn.
pub fn forget(id: &str) {
    HANDLES.with_borrow_mut(|h| h.remove(id));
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
    any_wheel: bool,
    on_scroll: Option<ValueHandler<f32>>,
}

pub fn scrollable(id: impl Into<SharedString>, content: impl IntoElement) -> Scrollable {
    Scrollable {
        id: id.into(),
        outer: div(),
        content: content.into_any_element(),
        horizontal: false,
        any_wheel: false,
        on_scroll: None,
    }
}

impl Scrollable {
    pub fn horizontal(mut self) -> Self {
        self.horizontal = true;
        self
    }

    /// Scrolls sideways with a plain mouse wheel too: for a rail nothing scrolls around.
    pub fn any_wheel(mut self) -> Self {
        self.any_wheel = true;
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

impl RenderOnce for Scrollable {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let id = self.id.to_string();
        let handle = handle(&id);
        seen(&id, window.current_view());
        let report: Option<Handler> = self.on_scroll.clone().map(|on_scroll| {
            let handle = handle.clone();
            let horizontal = self.horizontal;
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let o = handle.offset();
                let at = -f32::from(if horizontal { o.x } else { o.y });
                on_scroll(at, window, cx);
            }) as Handler
        });

        let inner = div().id(self.id.clone()).size_full().track_scroll(&handle);
        // A sideways rail lays its content out in a row, so the content keeps its own width
        // rather than the rail's and has somewhere to scroll; and it takes only sideways
        // scrolling, so the wheel over it moves the page around it, as iced's did.
        let inner = if self.horizontal {
            let rail = inner.flex().overflow_x_scroll();
            if self.any_wheel {
                rail
            } else {
                rail.restrict_scroll_to_axis()
            }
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

        let outer = self.outer.relative().overflow_hidden().child(inner);
        if self.horizontal {
            return outer;
        }
        outer.child(Bar::new(format!("{}-bar", self.id), handle).on_move(report))
    }
}

/// What a scrollbar moves: a scrollable's handle, or a list's state.
pub trait Track: 'static {
    /// How far down it can scroll and how far down it is, in points, as last laid out.
    fn span(&self) -> (f32, f32);
    /// Scrolls so `y` points are above the top.
    fn scroll(&self, y: f32);
    /// The thumb is taken or let go.
    fn grab(&self, _held: bool) {}
}

impl Track for ScrollHandle {
    fn span(&self) -> (f32, f32) {
        (f32::from(self.max_offset().y), -f32::from(self.offset().y))
    }

    fn scroll(&self, y: f32) {
        self.set_offset(point(self.offset().x, px(-y)));
    }
}

impl Track for ListState {
    fn span(&self) -> (f32, f32) {
        (
            f32::from(self.max_offset_for_scrollbar().y),
            -f32::from(self.scroll_px_offset_for_scrollbar().y),
        )
    }

    fn scroll(&self, y: f32) {
        self.set_offset_from_scrollbar(point(px(0.), px(-y)));
    }

    // A list keeps the height it measured while the thumb is held, so the thumb doesn't
    // jump as rows not measured before come into view.
    fn grab(&self, held: bool) {
        if held {
            self.scrollbar_drag_started();
        } else {
            self.scrollbar_drag_ended();
        }
    }
}

/// Where the thumb was taken: the pointer's height then, and how far down it was.
#[derive(Clone, Copy)]
struct Grab {
    from: Pixels,
    at: f32,
}

/// A vertical scrollbar down the right of its parent, which must be `relative` and as tall
/// as what scrolls. Drag the thumb, or press the track to bring the thumb there and drag
/// on; a drag keeps going when the pointer leaves the bar or the window, until the button
/// is let go.
///
/// It's drawn from where the scrolling part was laid out in the same frame, so put it after
/// that part.
#[derive(IntoElement)]
pub struct Bar {
    id: SharedString,
    track: Rc<dyn Track>,
    on_move: Option<Handler>,
}

impl Bar {
    pub fn new(id: impl Into<SharedString>, track: impl Track) -> Bar {
        Bar {
            id: id.into(),
            track: Rc::new(track),
            on_move: None,
        }
    }

    /// Called after a drag or a press scrolls.
    pub fn on_move(mut self, handler: Option<Handler>) -> Bar {
        self.on_move = handler;
        self
    }
}

/// The bar as laid out in a frame.
#[derive(Clone, Copy)]
struct Shape {
    max: f32,
    at: f32,
    thumb: Bounds<Pixels>,
    travel: f32,
}

impl RenderOnce for Bar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let grab = window.use_keyed_state(self.id, cx, |_, _| None::<Grab>);
        let track = self.track;
        let on_move = self.on_move;
        let c = theme::colors();
        let (rest, lit) = (alpha(c.text, 0.16), alpha(c.text, 0.4));
        canvas(
            {
                let track = track.clone();
                move |bounds, window, _| {
                    let (max, at) = track.span();
                    let view = f32::from(bounds.size.height);
                    if max <= 0.5 || view <= 0.0 {
                        return None;
                    }
                    let thumb = (view * view / (view + max)).max(24.0).min(view);
                    let travel = view - thumb;
                    let top = (at / max).clamp(0.0, 1.0) * travel;
                    let thumb = Bounds::new(
                        point(bounds.left(), bounds.top() + px(top)),
                        size(bounds.size.width, px(thumb)),
                    );
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    Some((
                        hitbox,
                        Shape {
                            max,
                            at,
                            thumb,
                            travel: travel.max(1.0),
                        },
                    ))
                }
            },
            move |bounds, shape, window, cx| {
                let Some((hitbox, s)) = shape else { return };
                let view = window.current_view();
                let held = grab.read(cx).is_some();
                let over = hitbox.is_hovered(window) && s.thumb.contains(&window.mouse_position());
                let fill = if held || over { lit } else { rest };
                window.paint_quad(gpui::fill(s.thumb, fill).corner_radii(px(4.)));

                let moved = {
                    let track = track.clone();
                    let on_move = on_move.clone();
                    move |y: f32, window: &mut Window, cx: &mut App| {
                        track.scroll(y.clamp(0.0, s.max));
                        cx.notify(view);
                        if let Some(on_move) = &on_move {
                            on_move(window, cx);
                        }
                    }
                };
                let let_go = {
                    let grab = grab.clone();
                    let track = track.clone();
                    move |cx: &mut App| {
                        if grab.read(cx).is_none() {
                            return;
                        }
                        track.grab(false);
                        grab.update(cx, |g, cx| {
                            *g = None;
                            cx.notify();
                        });
                    }
                };

                window.on_mouse_event({
                    let grab = grab.clone();
                    let track = track.clone();
                    let moved = moved.clone();
                    let hitbox = hitbox.clone();
                    move |e: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble
                            || e.button != MouseButton::Left
                            || !hitbox.is_hovered(window)
                        {
                            return;
                        }
                        let at = if s.thumb.contains(&e.position) {
                            s.at
                        } else {
                            let y = f32::from(e.position.y - bounds.top())
                                - f32::from(s.thumb.size.height) / 2.0;
                            y / s.travel * s.max
                        };
                        track.grab(true);
                        moved(at, window, cx);
                        let at = at.clamp(0.0, s.max);
                        grab.update(cx, |g, cx| {
                            *g = Some(Grab {
                                from: e.position.y,
                                at,
                            });
                            cx.notify();
                        });
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
                window.on_mouse_event({
                    let grab = grab.clone();
                    let let_go = let_go.clone();
                    move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let Some(g) = *grab.read(cx) else {
                            let now = hitbox.is_hovered(window) && s.thumb.contains(&e.position);
                            if now != over {
                                cx.notify(view);
                            }
                            return;
                        };
                        if e.pressed_button != Some(MouseButton::Left) {
                            let_go(cx);
                            return;
                        }
                        moved(
                            g.at + f32::from(e.position.y - g.from) / s.travel * s.max,
                            window,
                            cx,
                        );
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        let_go(cx);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .right_0()
        .h_full()
        .w(px(BAR_W))
    }
}
