//! What `update` hands back: work to do after a message, which may lead to more messages.
//!
//! The vocabulary is iced's: [`Task::none`], [`Task::done`], [`Task::perform`],
//! [`Task::run`], [`Task::batch`], [`Task::map`], [`Task::chain`], plus the window and widget
//! operations in [`window`] and [`widget`].
//!
//! A task is a list of [`Step`] streams. Futures and streams run on hon's tokio runtime (the
//! root spawns them with `rt.spawn`), and what they yield comes back to the main thread
//! through a channel, where messages go into `update` and operations run against the window.
//! Nothing here polls tokio I/O on a gpui executor.
//!
//! ```ignore
//! Task::perform(async move { fetch(url).await }, Message::Fetched)
//!     .chain(task::widget::focus(SEARCH_INPUT))
//! ```

use std::future::Future;
use std::sync::Arc;

use futures::future::{AbortHandle, Abortable};
use futures::stream::{self, BoxStream, Stream, StreamExt};

/// Something for the main thread: a message for `update`, or an operation on the window or
/// a widget whose outcome may become a message.
pub enum Step<M> {
    Message(M),
    Op(Op, Box<dyn FnOnce(Done) -> Option<M> + Send>),
}

impl<M: Send + 'static> Step<M> {
    fn map<N: Send + 'static>(self, f: Arc<dyn Fn(M) -> N + Send + Sync>) -> Step<N> {
        match self {
            Step::Message(m) => Step::Message(f(m)),
            Step::Op(op, then) => Step::Op(op, Box::new(move |done| then(done).map(|m| f(m)))),
        }
    }
}

/// Work done on the window, on the main thread.
pub type WindowFn = Box<dyn FnOnce(&mut gpui::Window, &mut gpui::App) + Send>;

/// An operation only the main thread can do.
pub enum Op {
    /// Reports [`Done::Mode`].
    WindowMode,
    SetMode(window::Mode),
    /// Starts moving the window with the pointer, as dragging a title bar does.
    Drag,
    GainFocus,
    /// Reports [`Done::Scale`].
    ScaleFactor,
    Close,
    Resize(f32, f32),
    Title(String),
    Focus(String),
    ScrollTo(String, widget::AbsoluteOffset),
    ScrollBy(String, widget::AbsoluteOffset),
    /// Anything else on the window, as turning the macOS glass on.
    Run(WindowFn),
}

impl std::fmt::Debug for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Op::WindowMode => write!(f, "WindowMode"),
            Op::SetMode(m) => write!(f, "SetMode({m:?})"),
            Op::Drag => write!(f, "Drag"),
            Op::GainFocus => write!(f, "GainFocus"),
            Op::ScaleFactor => write!(f, "ScaleFactor"),
            Op::Close => write!(f, "Close"),
            Op::Resize(w, h) => write!(f, "Resize({w}, {h})"),
            Op::Title(t) => write!(f, "Title({t:?})"),
            Op::Focus(id) => write!(f, "Focus({id:?})"),
            Op::ScrollTo(id, o) => write!(f, "ScrollTo({id:?}, {o:?})"),
            Op::ScrollBy(id, o) => write!(f, "ScrollBy({id:?}, {o:?})"),
            Op::Run(_) => write!(f, "Run"),
        }
    }
}

/// What an [`Op`] reports.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Done {
    Nothing,
    Mode(window::Mode),
    Scale(f32),
}

#[must_use = "a task does nothing unless update returns it"]
pub struct Task<M> {
    jobs: Vec<Job<M>>,
}

enum Job<M> {
    Now(Step<M>),
    Later(BoxStream<'static, Step<M>>),
}

impl<M: Send + 'static> Task<M> {
    pub fn none() -> Task<M> {
        Task { jobs: Vec::new() }
    }

    /// `message`, straight back into `update`.
    pub fn done(message: M) -> Task<M> {
        Task {
            jobs: vec![Job::Now(Step::Message(message))],
        }
    }

    /// Runs `future` on the tokio runtime and hands its output, through `map`, to `update`.
    pub fn perform<T: Send + 'static>(
        future: impl Future<Output = T> + Send + 'static,
        map: impl FnOnce(T) -> M + Send + 'static,
    ) -> Task<M> {
        let stream = stream::once(async move { Step::Message(map(future.await)) });
        Task {
            jobs: vec![Job::Later(stream.boxed())],
        }
    }

    /// Hands everything `stream` yields, through `map`, to `update`, until it ends.
    pub fn run<T: Send + 'static>(
        stream: impl Stream<Item = T> + Send + 'static,
        map: impl Fn(T) -> M + Send + 'static,
    ) -> Task<M> {
        Task {
            jobs: vec![Job::Later(
                stream.map(move |t| Step::Message(map(t))).boxed(),
            )],
        }
    }

    pub fn op(op: Op, then: impl FnOnce(Done) -> Option<M> + Send + 'static) -> Task<M> {
        Task {
            jobs: vec![Job::Now(Step::Op(op, Box::new(then)))],
        }
    }

    pub fn batch(tasks: impl IntoIterator<Item = Task<M>>) -> Task<M> {
        Task {
            jobs: tasks.into_iter().flat_map(|t| t.jobs).collect(),
        }
    }

    pub fn map<N: Send + 'static>(self, f: impl Fn(M) -> N + Send + Sync + 'static) -> Task<N> {
        let f: Arc<dyn Fn(M) -> N + Send + Sync> = Arc::new(f);
        Task {
            jobs: self
                .jobs
                .into_iter()
                .map(|job| match job {
                    Job::Now(step) => Job::Now(step.map(f.clone())),
                    Job::Later(s) => {
                        let f = f.clone();
                        Job::Later(s.map(move |step| step.map(f.clone())).boxed())
                    }
                })
                .collect(),
        }
    }

    /// `self`, then `next` once all of `self` is done.
    pub fn chain(self, next: Task<M>) -> Task<M> {
        if self.jobs.is_empty() {
            return next;
        }
        if next.jobs.is_empty() {
            return self;
        }
        let first = stream::select_all(self.jobs.into_iter().map(Job::into_stream));
        let then = stream::select_all(next.jobs.into_iter().map(Job::into_stream));
        Task {
            jobs: vec![Job::Later(first.chain(then).boxed())],
        }
    }

    /// The task, and a handle that stops it.
    pub fn abortable(self) -> (Task<M>, Handle) {
        let (abort, registration) = AbortHandle::new_pair();
        let all = stream::select_all(self.jobs.into_iter().map(Job::into_stream));
        let task = Task {
            jobs: vec![Job::Later(Abortable::new(all, registration).boxed())],
        };
        (task, Handle(abort))
    }

    pub fn is_none(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Splits the task into what the main thread does now and what runs on tokio.
    pub fn into_parts(self) -> (Vec<Step<M>>, Vec<BoxStream<'static, Step<M>>>) {
        let mut now = Vec::new();
        let mut later = Vec::new();
        for job in self.jobs {
            match job {
                Job::Now(step) => now.push(step),
                Job::Later(s) => later.push(s),
            }
        }
        (now, later)
    }
}

impl<M: Send + 'static> Job<M> {
    fn into_stream(self) -> BoxStream<'static, Step<M>> {
        match self {
            Job::Now(step) => stream::once(async move { step }).boxed(),
            Job::Later(s) => s,
        }
    }
}

/// Stops an [`abortable`](Task::abortable) task.
#[derive(Debug, Clone)]
pub struct Handle(AbortHandle);

impl Handle {
    pub fn abort(&self) {
        self.0.abort();
    }

    /// A guard that stops the task when it's dropped.
    pub fn abort_on_drop(self) -> AbortOnDrop {
        AbortOnDrop(self.0)
    }
}

/// Stops its task when dropped.
#[derive(Debug)]
pub struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Operations on hon's one window.
pub mod window {
    use super::{Done, Op, Task};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Mode {
        Windowed,
        Fullscreen,
    }

    /// Whether the window is fullscreen now.
    pub fn mode() -> Task<Mode> {
        Task::op(Op::WindowMode, |done| match done {
            Done::Mode(m) => Some(m),
            _ => None,
        })
    }

    pub fn set_mode<M: Send + 'static>(mode: Mode) -> Task<M> {
        Task::op(Op::SetMode(mode), |_| None)
    }

    /// Moves the window with the pointer, from a press on something that acts as a title bar.
    pub fn drag<M: Send + 'static>() -> Task<M> {
        Task::op(Op::Drag, |_| None)
    }

    pub fn gain_focus<M: Send + 'static>() -> Task<M> {
        Task::op(Op::GainFocus, |_| None)
    }

    pub fn scale_factor() -> Task<f32> {
        Task::op(Op::ScaleFactor, |done| match done {
            Done::Scale(s) => Some(s),
            _ => None,
        })
    }

    #[allow(dead_code, reason = "a window op for later")]
    pub fn close<M: Send + 'static>() -> Task<M> {
        Task::op(Op::Close, |_| None)
    }

    #[allow(dead_code, reason = "a window op for later")]
    pub fn resize<M: Send + 'static>(width: f32, height: f32) -> Task<M> {
        Task::op(Op::Resize(width, height), |_| None)
    }

    #[allow(dead_code, reason = "a window op for later")]
    pub fn set_title<M: Send + 'static>(title: impl Into<String>) -> Task<M> {
        Task::op(Op::Title(title.into()), |_| None)
    }

    /// Runs `f` on the window, on the main thread.
    pub fn run<M: Send + 'static>(
        f: impl FnOnce(&mut gpui::Window, &mut gpui::App) + Send + 'static,
    ) -> Task<M> {
        Task::op(Op::Run(Box::new(f)), |_| None)
    }
}

/// Operations on widgets, found by the id they were given (see `ui::scroll` and `ui::input`).
pub mod widget {
    use super::{Op, Task};

    #[derive(Debug, Clone, Copy, PartialEq, Default)]
    pub struct AbsoluteOffset {
        pub x: f32,
        pub y: f32,
    }

    /// Puts the keyboard focus in the text input `id`, now or as soon as it's drawn.
    pub fn focus<M: Send + 'static>(id: impl Into<String>) -> Task<M> {
        Task::op(Op::Focus(id.into()), |_| None)
    }

    /// Scrolls the scrollable `id` so `offset` is at its top left.
    pub fn scroll_to<M: Send + 'static>(id: impl Into<String>, offset: AbsoluteOffset) -> Task<M> {
        Task::op(Op::ScrollTo(id.into(), offset), |_| None)
    }

    pub fn scroll_by<M: Send + 'static>(id: impl Into<String>, by: AbsoluteOffset) -> Task<M> {
        Task::op(Op::ScrollBy(id.into(), by), |_| None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(task: Task<u32>) -> Vec<u32> {
        let (now, later) = task.into_parts();
        let mut out: Vec<u32> = now
            .into_iter()
            .filter_map(|s| match s {
                Step::Message(m) => Some(m),
                Step::Op(_, then) => then(Done::Nothing),
            })
            .collect();
        for s in later {
            for step in futures::executor::block_on(s.collect::<Vec<_>>()) {
                if let Step::Message(m) = step {
                    out.push(m);
                }
            }
        }
        out
    }

    #[test]
    fn tasks_map_batch_and_chain() {
        let t = Task::batch([Task::done(1), Task::perform(async { 2 }, |x| x)]).map(|x| x * 10);
        assert_eq!(messages(t), vec![10, 20]);
        let t = Task::perform(async { 1 }, |x| x).chain(Task::done(2));
        assert_eq!(messages(t), vec![1, 2]);
        assert!(Task::<u32>::none().is_none());
    }

    #[test]
    fn an_aborted_task_yields_nothing_more() {
        let (tx, rx) = futures::channel::mpsc::unbounded::<u32>();
        let (task, handle) = Task::run(rx, |x| x).abortable();
        tx.unbounded_send(1).unwrap();
        handle.abort();
        assert_eq!(messages(task), Vec::<u32>::new());
    }

    #[test]
    fn an_op_reports_through_its_map() {
        let t = window::mode().map(|m| u32::from(m == window::Mode::Fullscreen));
        let (now, _) = t.into_parts();
        let Some(Step::Op(Op::WindowMode, then)) = now.into_iter().next() else {
            panic!("an op");
        };
        assert_eq!(then(Done::Mode(window::Mode::Fullscreen)), Some(1));
    }
}
