//! A one-line text input. Its text is the app's (Elm style): the view passes the value in,
//! and every edit calls `on_input` with the new text, which `update` stores.
//!
//! ```ignore
//! ui::text_input(SEARCH_INPUT, &app.query, "Search series")
//!     .on_input(send_with(Message::Query))
//!     .on_submit(send(Message::Search))
//!     .w(px(380.))
//! ```
//!
//! The id finds it from `update`: `task::widget::focus(SEARCH_INPUT)` puts the caret in it,
//! now or as soon as it's drawn. Typing, IME composition, the arrows, Home and End (with
//! Shift to select), ⌘A/⌘C/⌘X/⌘V (Ctrl elsewhere), Backspace and Delete work as usual; Enter
//! calls `on_submit`. Escape, or a press anywhere outside the input, hands the keyboard back
//! to the window's root ([`set_home`]). While an input has the focus, the app's own
//! shortcuts are off ([`typing`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Div, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, GlobalElementId, InteractiveElement, IntoElement,
    KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels,
    Point, RenderOnce, ShapedLine, SharedString, Style, StyleRefinement, Styled, TextRun,
    UTF16Selection, UnderlineStyle, WeakFocusHandle, Window, div, fill, point, px, relative, size,
};

use super::{Handler, Look, ValueHandler};
use crate::theme::{self, Color, Font};

/// The colors inside an input.
#[derive(Debug, Clone, Copy)]
pub struct Ink {
    pub value: Color,
    pub placeholder: Color,
    pub selection: Color,
    pub caret: Color,
}

thread_local! {
    /// Each input's focus, by id, as last drawn. A field that stops being drawn loses its
    /// state, and one drawn again later has a new handle.
    static FOCUS: RefCell<HashMap<String, WeakFocusHandle>> = RefCell::new(HashMap::new());
    /// An input to focus once it's drawn, and how many more root frames to wait for it.
    static PENDING: RefCell<Option<(String, u8)>> = const { RefCell::new(None) };
    /// Where the keyboard goes when an input lets go of it: the root's own focus, which the
    /// app's key handlers hang off.
    static HOME: RefCell<Option<FocusHandle>> = const { RefCell::new(None) };
}

/// Root frames a focus request waits for its input to be drawn. The frame right after the
/// message that asked for it draws the new screen; a request still waiting after that is
/// for an input that isn't there.
const PENDING_FRAMES: u8 = 1;

/// Puts the keyboard focus in the input `id`, or in it once it's drawn.
pub fn focus(id: &str, window: &mut Window, cx: &mut App) {
    let handle = FOCUS
        .with_borrow(|f| f.get(id).and_then(WeakFocusHandle::upgrade))
        .filter(|h| h.is_rendered(window));
    match handle {
        Some(h) => {
            PENDING.set(None);
            window.focus(&h, cx);
        }
        None => PENDING.set(Some((id.to_string(), PENDING_FRAMES))),
    }
}

/// Whether a text input has the keyboard focus, so keys are for it.
pub fn typing(window: &Window) -> bool {
    FOCUS.with_borrow(|f| {
        f.values()
            .filter_map(WeakFocusHandle::upgrade)
            .any(|h| h.is_focused(window))
    })
}

/// Sets where the keyboard goes when an input lets go of it.
pub fn set_home(handle: FocusHandle) {
    HOME.set(Some(handle));
}

/// Hands the keyboard back to the root, or to nothing when there's no root.
pub fn release(window: &mut Window, cx: &mut App) {
    match HOME.with_borrow(Clone::clone) {
        Some(home) => window.focus(&home, cx),
        None => window.blur(cx),
    }
}

/// Counts a root frame against a waiting focus request, and drops it once it has waited
/// long enough. The root calls this as it draws, before the inputs are.
pub fn frame() {
    PENDING.with_borrow_mut(|p| match p {
        Some((_, 0)) => *p = None,
        Some((_, left)) => *left -= 1,
        None => {}
    });
}

#[derive(IntoElement)]
pub struct TextInput {
    id: SharedString,
    value: SharedString,
    placeholder: SharedString,
    on_input: Option<ValueHandler<String>>,
    on_submit: Option<Handler>,
    secure: bool,
    font: Font,
    size: f32,
    look: fn(bool, bool) -> (Look, Ink),
    outer: Div,
}

pub fn text_input(
    id: impl Into<SharedString>,
    value: &str,
    placeholder: impl Into<SharedString>,
) -> TextInput {
    TextInput {
        id: id.into(),
        value: SharedString::from(value.to_string()),
        placeholder: placeholder.into(),
        on_input: None,
        on_submit: None,
        secure: false,
        font: theme::BODY,
        size: 14.0,
        look: theme::field,
        outer: div(),
    }
}

impl TextInput {
    pub fn on_input(mut self, f: ValueHandler<String>) -> Self {
        self.on_input = Some(f);
        self
    }

    pub fn on_submit(mut self, f: Handler) -> Self {
        self.on_submit = Some(f);
        self
    }

    /// Shows dots for the characters, as for a token.
    pub fn secure(mut self, on: bool) -> Self {
        self.secure = on;
        self
    }

    pub fn font(mut self, font: Font, size: f32) -> Self {
        self.font = font;
        self.size = size;
        self
    }

    /// How it looks when `(focused, hovered)`.
    pub fn look(mut self, look: fn(bool, bool) -> (Look, Ink)) -> Self {
        self.look = look;
        self
    }
}

impl Styled for TextInput {
    fn style(&mut self) -> &mut StyleRefinement {
        self.outer.style()
    }
}

pub struct Field {
    focus: FocusHandle,
    content: String,
    placeholder: SharedString,
    secure: bool,
    ink: Ink,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    selecting: bool,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    on_input: Option<ValueHandler<String>>,
    on_submit: Option<Handler>,
}

impl RenderOnce for TextInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let field = window.use_keyed_state(ElementId::Name(self.id.clone()), cx, |_, cx| Field {
            focus: cx.focus_handle(),
            content: String::new(),
            placeholder: SharedString::default(),
            secure: false,
            ink: theme::field(false, false).1,
            selected: 0..0,
            reversed: false,
            marked: None,
            selecting: false,
            last_layout: None,
            last_bounds: None,
            on_input: None,
            on_submit: None,
        });
        let focus = field.read(cx).focus.clone();
        let focused = focus.is_focused(window);
        let (rest, ink) = (self.look)(focused, false);
        let (lit, _) = (self.look)(focused, true);
        field.update(cx, |f, _| {
            if f.content != self.value.as_ref() {
                f.content = self.value.to_string();
                let end = f.content.len();
                f.selected = f.selected.start.min(end)..f.selected.end.min(end);
                f.marked = None;
                while !f.content.is_char_boundary(f.selected.start) {
                    f.selected.start -= 1;
                }
                while !f.content.is_char_boundary(f.selected.end) {
                    f.selected.end -= 1;
                }
            }
            f.placeholder = self.placeholder.clone();
            f.secure = self.secure;
            f.ink = ink;
            f.on_input = self.on_input.clone();
            f.on_submit = self.on_submit.clone();
        });
        let id = self.id.to_string();
        FOCUS.with_borrow_mut(|f| {
            f.retain(|_, h| h.upgrade().is_some());
            f.insert(id.clone(), focus.downgrade());
        });
        if PENDING.with_borrow(|p| p.as_ref().is_some_and(|(p, _)| *p == id)) {
            PENDING.set(None);
            let focus = focus.clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }

        let keys = field.clone();
        let down = field.clone();
        let moved = field.clone();
        let up = field.clone();
        let up_out = field.clone();
        let out = focus.clone();
        let outer = super::text::font_of(self.outer, self.font)
            .text_size(px(self.size))
            .line_height(super::text::line_height());
        rest.on(outer)
            .id(ElementId::Name(self.id))
            .track_focus(&focus)
            .cursor(CursorStyle::IBeam)
            .flex()
            .items_center()
            .overflow_hidden()
            .hover(move |s| lit.on(s))
            .on_key_down(move |e, window, cx| {
                keys.update(cx, |f, cx| f.key(e, window, cx));
            })
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                window.prevent_default();
                down.update(cx, |f, cx| f.mouse_down(e, window, cx));
            })
            .on_mouse_move(move |e, window, cx| {
                moved.update(cx, |f, cx| f.mouse_move(e, window, cx));
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                up.update(cx, |f, _| f.selecting = false);
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                up_out.update(cx, |f, _| f.selecting = false);
            })
            // Buttons keep a press to themselves, so the root never takes the focus back on
            // its own.
            .on_mouse_down_out(move |_, window, cx| {
                if out.is_focused(window) {
                    release(window, cx);
                }
            })
            .child(Line { field })
    }
}

impl Field {
    fn command(e: &KeyDownEvent) -> bool {
        if cfg!(target_os = "macos") {
            e.keystroke.modifiers.platform
        } else {
            e.keystroke.modifiers.control
        }
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let shift = e.keystroke.modifiers.shift;
        let handled = match e.keystroke.key.as_str() {
            "backspace" => {
                if self.selected.is_empty() {
                    let to = self.previous_boundary(self.cursor());
                    self.select_to(to, cx);
                }
                self.replace(None, "", window, cx);
                true
            }
            "delete" => {
                if self.selected.is_empty() {
                    let to = self.next_boundary(self.cursor());
                    self.select_to(to, cx);
                }
                self.replace(None, "", window, cx);
                true
            }
            "left" if shift => {
                let to = self.previous_boundary(self.cursor());
                self.select_to(to, cx);
                true
            }
            "right" if shift => {
                let to = self.next_boundary(self.cursor());
                self.select_to(to, cx);
                true
            }
            "left" => {
                let to = if self.selected.is_empty() {
                    self.previous_boundary(self.cursor())
                } else {
                    self.selected.start
                };
                self.move_to(to, cx);
                true
            }
            "right" => {
                let to = if self.selected.is_empty() {
                    self.next_boundary(self.cursor())
                } else {
                    self.selected.end
                };
                self.move_to(to, cx);
                true
            }
            "home" | "up" if shift => {
                self.select_to(0, cx);
                true
            }
            "end" | "down" if shift => {
                self.select_to(self.content.len(), cx);
                true
            }
            "home" | "up" => {
                self.move_to(0, cx);
                true
            }
            "end" | "down" => {
                self.move_to(self.content.len(), cx);
                true
            }
            "enter" => {
                if let Some(submit) = self.on_submit.clone() {
                    submit(window, cx);
                }
                true
            }
            "escape" => {
                release(window, cx);
                cx.notify();
                true
            }
            "a" if Self::command(e) => {
                self.move_to(0, cx);
                self.select_to(self.content.len(), cx);
                true
            }
            "c" | "x" if Self::command(e) => {
                if !self.selected.is_empty() && !self.secure {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.content[self.selected.clone()].to_string(),
                    ));
                    if e.keystroke.key == "x" {
                        self.replace(None, "", window, cx);
                    }
                }
                true
            }
            "v" if Self::command(e) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace(None, &text.replace('\n', " "), window, cx);
                }
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.selecting = true;
        window.focus(&self.focus, cx);
        let at = self.index_for(e.position);
        if e.modifiers.shift {
            self.select_to(at, cx);
        } else if e.click_count >= 2 {
            self.move_to(0, cx);
            self.select_to(self.content.len(), cx);
        } else {
            self.move_to(at, cx);
        }
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && e.pressed_button == Some(MouseButton::Left) {
            let at = self.index_for(e.position);
            self.select_to(at, cx);
        }
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected = offset..offset;
        self.reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content[..offset]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content[offset..]
            .chars()
            .next()
            .map_or(self.content.len(), |c| offset + c.len_utf8())
    }

    /// The text as drawn: dots for a secure input.
    fn shown(&self) -> String {
        if self.secure {
            "•".repeat(self.content.chars().count())
        } else {
            self.content.clone()
        }
    }

    /// Where `i`, a byte in the text, is in [`shown`](Self::shown).
    fn shown_index(&self, i: usize) -> usize {
        if self.secure {
            self.content[..i].chars().count() * '•'.len_utf8()
        } else {
            i
        }
    }

    fn index_for(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if self.content.is_empty() || position.x <= bounds.left() {
            return 0;
        }
        let shown = line.closest_index_for_x(position.x - bounds.left());
        if !self.secure {
            return shown.min(self.content.len());
        }
        let chars = shown / '•'.len_utf8();
        self.content
            .char_indices()
            .nth(chars)
            .map_or(self.content.len(), |(i, _)| i)
    }

    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        self.content = format!(
            "{}{}{}",
            &self.content[..range.start],
            text,
            &self.content[range.end..]
        );
        let at = range.start + text.len();
        self.selected = at..at;
        self.reversed = false;
        self.marked = None;
        cx.notify();
        if let Some(on_input) = self.on_input.clone() {
            on_input(self.content.clone(), window, cx);
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.content.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        let mut utf8 = 0;
        for ch in self.content.chars() {
            if utf8 >= offset {
                break;
            }
            utf8 += ch.len_utf8();
            utf16 += ch.len_utf16();
        }
        utf16
    }

    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(r.start)..self.offset_to_utf16(r.end)
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(r.start)..self.offset_from_utf16(r.end)
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected),
            reversed: self.reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.range_from_utf16(&r));
        self.replace(range, text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|r| self.range_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        self.content = format!(
            "{}{}{}",
            &self.content[..range.start],
            text,
            &self.content[range.end..]
        );
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        let start16 = self.offset_to_utf16(range.start);
        let len16 = text.encode_utf16().count();
        self.selected = selected
            .map(|s| {
                self.range_from_utf16(&(start16 + s.start.min(len16)..start16 + s.end.min(len16)))
            })
            .unwrap_or(range.start + text.len()..range.start + text.len());
        self.reversed = false;
        cx.notify();
        if let Some(on_input) = self.on_input.clone() {
            on_input(self.content.clone(), window, cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range);
        Some(Bounds::from_corners(
            point(
                bounds.left() + line.x_for_index(self.shown_index(range.start)),
                bounds.top(),
            ),
            point(
                bounds.left() + line.x_for_index(self.shown_index(range.end)),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&p)?;
        let line = self.last_layout.as_ref()?;
        let i = line.closest_index_for_x(local.x);
        Some(self.offset_to_utf16(i.min(self.content.len())))
    }
}

/// The text, caret and selection, drawn with the input's text style.
struct Line {
    field: Entity<Field>,
}

struct Painted {
    line: Option<ShapedLine>,
    /// Where the whole line sits: shifted left when it's longer than the field, so the
    /// caret stays in view.
    text: Bounds<Pixels>,
    caret: Option<gpui::PaintQuad>,
    selection: Option<gpui::PaintQuad>,
}

impl Element for Line {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Painted {
        let f = self.field.read(cx);
        let style = window.text_style();
        let empty = f.content.is_empty();
        let (shown, color) = if empty {
            (f.placeholder.to_string(), f.ink.placeholder)
        } else {
            (f.shown(), f.ink.value)
        };
        let run = TextRun {
            len: shown.len(),
            font: style.font(),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match f.marked.as_ref().filter(|_| !empty) {
            Some(m) => [
                TextRun {
                    len: m.start,
                    ..run.clone()
                },
                TextRun {
                    len: m.end - m.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: shown.len() - m.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect(),
            None => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(shown.into(), font_size, &runs, None);
        let (start, end) = if empty {
            (0, 0)
        } else {
            (
                f.shown_index(f.selected.start),
                f.shown_index(f.selected.end),
            )
        };
        let cursor = if f.reversed { start } else { end };
        let shift = (line.x_for_index(cursor) + px(2.) - bounds.size.width).max(px(0.));
        let bounds = Bounds::new(
            point(bounds.left() - shift, bounds.top()),
            size(bounds.size.width + shift, bounds.size.height),
        );
        let (selection, caret) = if start == end {
            let x = if empty {
                px(0.)
            } else {
                line.x_for_index(cursor)
            };
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + x, bounds.top()),
                        size(px(1.5), bounds.size.height),
                    ),
                    gpui::Hsla::from(f.ink.caret),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(bounds.left() + line.x_for_index(start), bounds.top()),
                        point(bounds.left() + line.x_for_index(end), bounds.bottom()),
                    ),
                    gpui::Hsla::from(f.ink.selection),
                )),
                None,
            )
        };
        Painted {
            line: Some(line),
            text: bounds,
            caret,
            selection,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Painted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.field.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.field.clone()),
            cx,
        );
        let focused = focus.is_focused(window);
        let Some(line) = painted.line.take() else {
            return;
        };
        let text = painted.text;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            if focused && let Some(selection) = painted.selection.take() {
                window.paint_quad(selection);
            }
            let _ = line.paint(
                text.origin,
                window.line_height(),
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );
            if focused && let Some(caret) = painted.caret.take() {
                window.paint_quad(caret);
            }
        });
        self.field.update(cx, |f, _| {
            f.last_layout = Some(line);
            f.last_bounds = Some(text);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui::prelude::FluentBuilder;
    use gpui::{
        AppContext, Context, FocusHandle, HeadlessAppContext, InteractiveElement, IntoElement,
        KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
        ParentElement, PlatformInput, Render, Styled, Window, WindowHandle, div, point, px,
    };

    use super::super::{Look, button};
    use super::{set_home, text_input, typing};

    /// A root as hon's: it takes the keys the inputs leave, and only while nobody types.
    struct Probe {
        focus: FocusHandle,
        shown: bool,
        keys: Vec<String>,
        text: Rc<RefCell<String>>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            super::frame();
            let text = self.text.clone();
            div()
                .id("root")
                .track_focus(&self.focus)
                .size_full()
                .on_key_down(cx.listener(|p, e: &KeyDownEvent, window, _| {
                    if !typing(window) {
                        p.keys.push(e.keystroke.key.clone());
                    }
                }))
                .when(self.shown, |d| {
                    d.child(
                        text_input("field", &self.text.borrow(), "")
                            .on_input(Rc::new(move |s, window, _| {
                                *text.borrow_mut() = s;
                                window.refresh();
                            }))
                            .w(px(200.))
                            .h(px(30.)),
                    )
                })
                .child(
                    button("button", |_| Look::default(), Some(Rc::new(|_, _| {})))
                        .absolute()
                        .left(px(300.))
                        .top_0()
                        .size(px(40.)),
                )
        }
    }

    struct Bench {
        cx: HeadlessAppContext,
        window: WindowHandle<Probe>,
    }

    impl Bench {
        /// With `fallback`, the probe takes the keyboard back when an input goes with it,
        /// as the root does; without, only the input's own letting go hands it back.
        fn new(fallback: bool) -> Bench {
            let text = Arc::new(gpui::NoopTextSystem::new());
            let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
            let window = cx
                .open_window(gpui::size(px(600.), px(200.)), |window, cx| {
                    cx.new(|cx| {
                        let focus = cx.focus_handle();
                        window.focus(&focus, cx);
                        set_home(focus.clone());
                        if fallback {
                            cx.on_focus_lost(window, |p: &mut Probe, window, cx| {
                                window.focus(&p.focus, cx)
                            })
                            .detach();
                        }
                        Probe {
                            focus,
                            shown: true,
                            keys: Vec::new(),
                            text: Rc::default(),
                        }
                    })
                })
                .unwrap();
            cx.run_until_parked();
            Bench { cx, window }
        }

        fn with<R>(
            &mut self,
            f: impl FnOnce(&mut Probe, &mut Window, &mut Context<Probe>) -> R,
        ) -> R {
            let r = self.window.update(&mut self.cx, f).unwrap();
            self.cx.run_until_parked();
            r
        }

        /// Runs `f` on the window, with the probe free for its listeners to update.
        fn win<R>(&mut self, f: impl FnOnce(&mut Window, &mut gpui::App) -> R) -> R {
            let r = self
                .cx
                .update_window(self.window.into(), |_, window, cx| f(window, cx))
                .unwrap();
            self.cx.run_until_parked();
            r
        }

        fn focus(&mut self, id: &'static str) {
            self.win(|window, cx| super::focus(id, window, cx));
        }

        fn keys(&mut self, keys: &'static str) {
            for key in keys.split(' ') {
                let key = Keystroke::parse(key).unwrap();
                self.win(|window, cx| {
                    window.dispatch_keystroke(key, cx);
                });
            }
        }

        fn click(&mut self, x: f32, y: f32) {
            let position = point(px(x), px(y));
            self.win(|window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    }),
                    cx,
                );
            });
        }

        fn show(&mut self, shown: bool) {
            self.with(|p, _, cx| {
                p.shown = shown;
                cx.notify();
            });
        }

        fn typing(&mut self) -> bool {
            self.win(|window, _| typing(window))
        }

        /// The keys the root got, taken.
        fn root_keys(&mut self) -> Vec<String> {
            self.with(|p, _, _| std::mem::take(&mut p.keys))
        }

        fn text(&mut self) -> String {
            self.with(|p, _, _| p.text.borrow().clone())
        }
    }

    #[test]
    fn escape_hands_the_keyboard_back_to_the_root() {
        let mut b = Bench::new(false);
        b.focus("field");
        b.keys("h i");
        assert_eq!(b.text(), "hi");
        assert!(b.root_keys().is_empty(), "the root left the typing alone");
        b.keys("escape");
        assert!(!b.typing(), "the input let go");
        b.keys("j escape");
        assert_eq!(
            b.root_keys(),
            ["j", "escape"],
            "the root has the keys again"
        );
        assert_eq!(b.text(), "hi");
    }

    #[test]
    fn a_press_outside_the_input_lets_go_of_it() {
        let mut b = Bench::new(false);
        b.focus("field");
        b.keys("a");
        b.click(320., 20.);
        assert!(
            !b.typing(),
            "a button's press took the keyboard from the input"
        );
        b.keys("j");
        assert_eq!(b.root_keys(), ["j"]);
        assert_eq!(b.text(), "a");

        b.click(20., 15.);
        assert!(b.typing(), "a press in the input takes the keyboard");
        b.click(500., 150.);
        assert!(!b.typing(), "so does a press on bare background");
    }

    #[test]
    fn an_input_that_goes_takes_the_keyboard_with_it_no_more() {
        let mut b = Bench::new(true);
        b.focus("field");
        b.show(false);
        assert!(!b.typing());
        b.keys("j");
        assert_eq!(b.root_keys(), ["j"], "the root has the keys again");
    }

    /// An input drawn before, gone, then asked for in the same update that brings it back:
    /// its old focus is dead, so the new one gets the keyboard once it's drawn.
    #[test]
    fn focusing_an_input_that_comes_back_focuses_the_new_one() {
        let mut b = Bench::new(false);
        b.focus("field");
        b.keys("escape");
        b.show(false);
        b.with(|p, window, cx| {
            p.shown = true;
            super::focus("field", window, cx);
            cx.notify();
        });
        assert!(b.typing(), "the input that came back has the keyboard");
        b.keys("o k");
        assert_eq!(b.text(), "ok");
        assert!(b.root_keys().is_empty());
    }

    #[test]
    fn a_focus_request_for_an_input_not_drawn_lapses() {
        let mut b = Bench::new(false);
        b.show(false);
        b.focus("field");
        for _ in 0..2 {
            b.with(|_, _, cx| cx.notify());
        }
        b.show(true);
        assert!(!b.typing(), "the input came too late to take the keyboard");
        b.keys("j");
        assert_eq!(b.root_keys(), ["j"]);
    }
}
