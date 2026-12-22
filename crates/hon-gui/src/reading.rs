//! What a tab reads with: pages of pictures, or text.

use gpui::AnyElement;
use hon_core::model::ChapterRef;
use tokio::runtime::Handle;

use crate::Message;
use crate::novel::TextReader;
use crate::reader::Reader;
use crate::task::Task;

pub enum Reading {
    Pages(Box<Reader>),
    Text(Box<TextReader>),
}

/// The same call on whichever reader it is.
macro_rules! either {
    ($self:expr, $r:ident => $call:expr) => {
        match $self {
            Reading::Pages($r) => $call,
            Reading::Text($r) => $call,
        }
    };
}

impl Reading {
    pub fn pages(&self) -> Option<&Reader> {
        match self {
            Reading::Pages(r) => Some(r),
            Reading::Text(_) => None,
        }
    }

    pub fn pages_mut(&mut self) -> Option<&mut Reader> {
        match self {
            Reading::Pages(r) => Some(r),
            Reading::Text(_) => None,
        }
    }

    pub fn text(&self) -> Option<&TextReader> {
        match self {
            Reading::Text(r) => Some(r),
            Reading::Pages(_) => None,
        }
    }

    pub fn text_mut(&mut self) -> Option<&mut TextReader> {
        match self {
            Reading::Text(r) => Some(r),
            Reading::Pages(_) => None,
        }
    }

    pub fn chapter(&self) -> &ChapterRef {
        either!(self, r => r.chapter())
    }

    pub fn recolor(&mut self) {
        either!(self, r => r.recolor());
    }

    pub fn autoscrolling(&self) -> bool {
        either!(self, r => r.autoscrolling())
    }

    /// The tick a frame gives a reader that scrolls by itself.
    pub fn frame(&self, tab: u64, now: std::time::Instant) -> Message {
        match self {
            Reading::Pages(_) => Message::Reader(tab, crate::reader::Msg::Frame(now)),
            Reading::Text(_) => Message::Text(tab, crate::novel::Msg::Frame(now)),
        }
    }

    pub fn fullscreen(&self) -> bool {
        either!(self, r => r.fullscreen())
    }

    pub fn set_fullscreen(&mut self, on: bool) {
        either!(self, r => r.set_fullscreen(on));
    }

    pub fn immersive(&self) -> bool {
        either!(self, r => r.immersive())
    }

    pub fn rest(&mut self) {
        either!(self, r => r.rest());
    }

    pub fn more_chapters(&mut self, fresh: &[ChapterRef]) {
        either!(self, r => r.more_chapters(fresh));
    }

    pub fn escape(&mut self, tab: u64) -> Option<Task<Message>> {
        match self {
            Reading::Pages(r) => Some(r.escape()?.map(move |m| Message::Reader(tab, m))),
            Reading::Text(r) => Some(r.escape()?.map(move |m| Message::Text(tab, m))),
        }
    }

    pub fn set_window(&mut self, tab: u64, window: (f32, f32)) -> Task<Message> {
        match self {
            Reading::Pages(r) => r.set_window(window).map(move |m| Message::Reader(tab, m)),
            Reading::Text(r) => {
                r.set_window(window);
                Task::none()
            }
        }
    }

    pub fn view(&self, tab: u64) -> AnyElement {
        match self {
            Reading::Pages(r) => r.view(tab),
            Reading::Text(r) => r.view(),
        }
    }

    // Decoded pages, which only pictures have to look after: those in a text are drawn by
    // `ui::picture`, which decodes them when it needs them.

    pub fn set_scale(&mut self, tab: u64, scale: f32, rt: &Handle) -> Option<Task<Message>> {
        let task = self.pages_mut()?.set_scale(scale, rt);
        Some(task.map(move |m| Message::Reader(tab, m)))
    }

    pub fn shown_again(&mut self, tab: u64, rt: &Handle) -> Option<Task<Message>> {
        let task = self.pages_mut()?.shown_again(rt);
        Some(task.map(move |m| Message::Reader(tab, m)))
    }

    pub fn purged(&mut self, tab: u64, rt: &Handle) -> Option<Task<Message>> {
        let task = self.pages_mut()?.purged(rt);
        Some(task.map(move |m| Message::Reader(tab, m)))
    }
}
