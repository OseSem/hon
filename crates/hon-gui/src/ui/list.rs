//! A long list that builds only the rows on screen, for lists that can run to hundreds or
//! thousands of rows: a series' chapters, the library's cover grid (a row of cards per
//! row), updates, history.
//!
//! Every row must be the same height, which is what lets gpui skip the rest: gpui measures
//! the first row and takes its height for all, so give each row a fixed `.h(px(…))`.
//!
//! ```ignore
//! let titles: Rc<[String]> = …; // or read the app from `cx` with `crate::read_app`
//! ui::rows("chapters", titles.len(), move |i, _window, _cx| {
//!     chapter_row(&titles[i]).h(px(52.)).into_any_element()
//! })
//! .size_full()
//! ```
//!
//! The row builder is `'static`, so it can't borrow the app's state from the view. Either
//! capture what the rows need in an `Rc` (cheap to clone, built once per render), or read
//! the app inside the builder with `crate::read_app(cx, |app| …)`, which is free: gpui calls
//! the builder during layout, when nothing has the app borrowed.
//!
//! The list scrolls on its own, with the same scrollbar as a [`scrollable`](super::scroll),
//! and is reachable from `update` by its id as a scrollable is:
//! `task::widget::scroll_to("chapters", …)`.

use std::ops::Range;

use gpui::{
    AnyElement, App, IntoElement, ParentElement, RenderOnce, SharedString, StyleRefinement, Styled,
    UniformListScrollHandle, Window, div, uniform_list,
};

thread_local! {
    static HANDLES: std::cell::RefCell<std::collections::HashMap<String, UniformListScrollHandle>> =
        Default::default();
}

type Row = Box<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

#[derive(IntoElement)]
pub struct Rows {
    id: SharedString,
    count: usize,
    row: Row,
    outer: gpui::Div,
}

pub fn rows(
    id: impl Into<SharedString>,
    count: usize,
    row: impl Fn(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> Rows {
    Rows {
        id: id.into(),
        count,
        row: Box::new(row),
        outer: div(),
    }
}

impl Styled for Rows {
    fn style(&mut self) -> &mut StyleRefinement {
        self.outer.style()
    }
}

impl RenderOnce for Rows {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let key = self.id.to_string();
        // A page forgotten since (`scroll::forget_pages`) starts again at its top.
        let forgotten = !super::scroll::known(&key);
        let handle = HANDLES.with_borrow_mut(|h| {
            if forgotten {
                h.remove(&key);
            }
            h.entry(key.clone()).or_default().clone()
        });
        let base = handle.0.borrow().base_handle.clone();
        super::scroll::adopt(&key, base.clone(), window.current_view());
        let row = self.row;
        let list = uniform_list(
            self.id,
            self.count,
            move |range: Range<usize>, window, cx| {
                range.map(|i| row(i, window, cx)).collect::<Vec<_>>()
            },
        )
        .track_scroll(&handle)
        .size_full();
        self.outer
            .relative()
            .child(list)
            .child(super::scroll::Bar::new(format!("{key}-bar"), base))
    }
}
