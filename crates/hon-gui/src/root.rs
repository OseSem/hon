//! Where the Elm app meets gpui: the window's one root entity owns the [`App`], hands it
//! messages, runs the tasks it returns, keeps its subscriptions going, and draws it.
//!
//! Messages come from three places:
//!
//! - controls, through [`send`]: handled at once, inside the event that sent them, so a
//!   window drag or a focus change lands while the click is still going;
//! - tasks and subscriptions running on tokio, through one channel the root drains on the
//!   main thread;
//! - window events (keys, resizes, dropped files, the mouse's back and forward buttons),
//!   from the root element's listeners.
//!
//! After each batch the root syncs the shell's cached parts ([`Shell::sync`]), restarts any
//! subscription whose key changed, and redraws. Each frame it draws starts by letting go of
//! decoded pictures over budget ([`ui::image::next_frame`]).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::{AbortHandle, Abortable};
use futures::stream::BoxStream;
use gpui::{
    AnyElement, Context, ExternalPaths, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    KeyUpEvent, MouseButton, NavigationDirection, ParentElement, Render, Styled, WeakEntity,
    Window, div, px,
};
use tokio::runtime::Handle;

use crate::task::{Done, Op, Step, Task, window::Mode};
use crate::theme::source::Theme as _;
use crate::theme::{self, Color};
use crate::ui::keyboard::{self, Key};
use crate::ui::{self, Handler};
use crate::views::shell::Shell;
use crate::{App, Message, Size};

thread_local! {
    static ROOT: RefCell<Option<WeakEntity<Root>>> = const { RefCell::new(None) };
    static REVISION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts the app's changes: each batch of messages, and each root made. What a view works
/// out from the app alone holds until this moves on.
pub fn revision() -> u64 {
    REVISION.get()
}

fn changed() {
    REVISION.set(REVISION.get() + 1);
}

/// A handler that hands `message` to `update`.
pub fn send(message: Message) -> Handler {
    Rc::new(move |window, cx| dispatch(message.clone(), window, cx))
}

/// A handler that makes a message of the value it's handed, as a text input's text.
pub fn send_with<T: 'static>(f: impl Fn(T) -> Message + 'static) -> ui::ValueHandler<T> {
    Rc::new(move |value, window, cx| dispatch(f(value), window, cx))
}

fn dispatch(message: Message, window: &mut Window, cx: &mut gpui::App) {
    let Some(root) = ROOT.with_borrow(|r| r.as_ref().and_then(WeakEntity::upgrade)) else {
        return;
    };
    root.update(cx, |root, cx| {
        root.steps(vec![Step::Message(message)], window, cx)
    });
}

/// Reads the app, from code that can't borrow it from a view, as a virtual list's rows.
/// `None` outside a window, or while the root is busy.
pub fn read_app<R>(cx: &gpui::App, f: impl FnOnce(&App) -> R) -> Option<R> {
    let root = ROOT.with_borrow(|r| r.as_ref().and_then(WeakEntity::upgrade))?;
    Some(f(&root.read(cx).app))
}

/// As [`read_app`], for drawing that needs `cx` besides the app.
pub fn with_app<R>(cx: &mut gpui::App, f: impl FnOnce(&App, &mut gpui::App) -> R) -> Option<R> {
    let root = ROOT.with_borrow(|r| r.as_ref().and_then(WeakEntity::upgrade))?;
    // Leased while `f` runs, so it can have `cx` to itself.
    Some(root.update(cx, |root, cx| f(&root.app, cx)))
}

/// A subscription running on tokio, and what it was started for.
struct Running<K> {
    key: K,
    stop: AbortHandle,
}

impl<K> Drop for Running<K> {
    fn drop(&mut self) {
        self.stop.abort();
    }
}

#[derive(Default)]
struct Subscriptions {
    local: Option<Running<Vec<PathBuf>>>,
    theme: Option<Running<(crate::theme::source::Source, crate::theme::source::Places)>>,
    always: Vec<Running<()>>,
}

pub struct Root {
    pub app: App,
    shell: Shell,
    rt: Handle,
    tx: Option<UnboundedSender<Step<Message>>>,
    subs: Subscriptions,
    focus: FocusHandle,
    /// A frame tick is asked for, for the reader's autoscroll.
    frame_asked: bool,
    /// Paints the palette's background under glass, as iced's screenshots did: a picture
    /// has no desktop behind it.
    opaque: bool,
    /// The screen and tab last drawn, to start a new one at its top.
    shown: (crate::Screen, Option<u64>),
    /// What a root that only draws would have run, for the test to.
    #[cfg(test)]
    held: std::cell::RefCell<Vec<BoxStream<'static, Step<Message>>>>,
}

impl Root {
    /// The root of a real window: runs `boot`'s task and the subscriptions.
    pub fn new(app: App, boot: Task<Message>, window: &mut Window, cx: &mut Context<Root>) -> Root {
        ROOT.set(Some(cx.entity().downgrade()));
        changed();
        let (tx, rx) = unbounded();
        let rt = app.rt.clone();
        let mut root = Root {
            shell: Shell::new(&app, cx),
            app,
            rt,
            tx: Some(tx),
            subs: Subscriptions::default(),
            focus: cx.focus_handle(),
            frame_asked: false,
            opaque: false,
            shown: (crate::Screen::Home, None),
            #[cfg(test)]
            held: Default::default(),
        };
        root.drain(rx, window, cx);
        root.watch_window(window, cx);
        root.start_always();
        let scale = crate::task::window::scale_factor().map(Message::Scale);
        // The window may not be the size asked for: a small screen or a tiling window
        // manager decides, and gpui reports only later changes.
        let mut steps = vec![Step::Message(Message::Resized(viewport(window)))];
        for task in [boot, scale] {
            let (now, later) = task.into_parts();
            steps.extend(now);
            root.spawn(later);
        }
        root.steps(steps, window, cx);
        window.focus(&root.focus, cx);
        ui::input::set_home(root.focus.clone());
        ui::image::when_purged(send(Message::Purged));
        // An input that goes while it has the keyboard takes it nowhere: the keys would
        // reach no handler of the app's.
        cx.on_focus_lost(window, |root, window, cx| window.focus(&root.focus, cx))
            .detach();
        root
    }

    /// A root that only draws `app`, as the screenshots do: no subscriptions, and messages
    /// go nowhere.
    #[cfg(test)]
    pub fn still(app: App, cx: &mut Context<Root>) -> Root {
        ROOT.set(Some(cx.entity().downgrade()));
        changed();
        Root {
            shell: Shell::new(&app, cx),
            rt: app.rt.clone(),
            app,
            tx: None,
            subs: Subscriptions::default(),
            focus: cx.focus_handle(),
            frame_asked: false,
            opaque: true,
            shown: (crate::Screen::Home, None),
            #[cfg(test)]
            held: Default::default(),
        }
    }

    /// The work drawing led to, as a reader loading the next chapter.
    #[cfg(test)]
    pub fn take_held(&mut self) -> Vec<BoxStream<'static, Step<Message>>> {
        self.held.take()
    }

    /// Hands back the app, leaving an empty one.
    #[cfg(test)]
    pub fn take_app(&mut self) -> App {
        std::mem::replace(&mut self.app, App::empty(self.rt.clone()))
    }

    /// Reads the channel tasks send on, on the main thread, a batch at a time.
    fn drain(
        &mut self,
        mut rx: UnboundedReceiver<Step<Message>>,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                let alive = this.update_in(cx, |root, window, cx| root.steps(batch, window, cx));
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn watch_window(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        // Wayland settles on who draws the frame after the window opens.
        cx.observe_window_appearance(window, |_, window, _| window.refresh())
            .detach();
        cx.observe_window_bounds(window, |root, window, cx| {
            let size = viewport(window);
            // Bounds change when the window moves too; only a new size is news to the app.
            if size == root.app.window {
                return;
            }
            root.steps(vec![Step::Message(Message::Resized(size))], window, cx);
        })
        .detach();
        let mut scale = window.scale_factor();
        cx.observe_window_bounds(window, move |root, window, cx| {
            let now = window.scale_factor();
            if now != scale {
                scale = now;
                root.steps(vec![Step::Message(Message::Scale(now))], window, cx);
            }
        })
        .detach();
    }

    /// Runs a stream on tokio, sending what it yields to the main thread.
    fn spawn(&self, streams: Vec<BoxStream<'static, Step<Message>>>) {
        let Some(tx) = &self.tx else {
            #[cfg(test)]
            self.held.borrow_mut().extend(streams);
            return;
        };
        for mut stream in streams {
            let tx = tx.clone();
            self.rt.spawn(async move {
                while let Some(step) = stream.next().await {
                    if tx.unbounded_send(step).is_err() {
                        break;
                    }
                }
            });
        }
    }

    /// Runs a long-lived stream of messages on tokio until it's aborted.
    fn subscribe<K>(&self, key: K, stream: BoxStream<'static, Message>) -> Option<Running<K>> {
        let tx = self.tx.clone()?;
        let (stop, registration) = AbortHandle::new_pair();
        let mut stream = Abortable::new(stream, registration);
        self.rt.spawn(async move {
            while let Some(m) = stream.next().await {
                if tx.unbounded_send(Step::Message(m)).is_err() {
                    break;
                }
            }
        });
        Some(Running { key, stop })
    }

    fn start_always(&mut self) {
        let launches = crate::instance::launches().map(Message::Launched).boxed();
        // Always, so the desktop's card shows its accent even when it isn't the look in use.
        let desktop = theme::watch::desktop().map(Message::Desktop).boxed();
        self.subs.always = [launches, desktop]
            .into_iter()
            .filter_map(|s| self.subscribe((), s))
            .collect();
    }

    /// Starts, stops or restarts the subscriptions whose key changed.
    fn resubscribe(&mut self) {
        if self.tx.is_none() {
            return;
        }
        let roots = self.app.local.as_ref().map(|l| l.roots());
        if self.subs.local.as_ref().map(|r| &r.key) != roots.as_ref() {
            self.subs.local = roots.and_then(|roots| {
                let stream = crate::watch::changes(&roots).map(Message::Watch).boxed();
                self.subscribe(roots, stream)
            });
        }
        let theme = self.app.places.as_ref().and_then(|places| {
            (!self.app.prefs.theme.watches(places).is_empty())
                .then(|| (self.app.prefs.theme.clone(), places.clone()))
        });
        if self.subs.theme.as_ref().map(|r| &r.key) != theme.as_ref() {
            self.subs.theme = theme.and_then(|key| {
                let stream = theme::watch::changes(&key).map(Message::ThemeRead).boxed();
                self.subscribe(key, stream)
            });
        }
    }

    /// Hands messages to `update` and runs what they lead to, then brings everything that
    /// depends on the app up to date.
    pub fn steps(
        &mut self,
        steps: Vec<Step<Message>>,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let mut queue: VecDeque<Step<Message>> = steps.into();
        while let Some(step) = queue.pop_front() {
            let message = match step {
                Step::Message(m) => m,
                Step::Op(op, then) => {
                    let done = self.op(op, window, cx);
                    match then(done) {
                        Some(m) => m,
                        None => continue,
                    }
                }
            };
            if let Message::Reader(_, crate::reader::Msg::Frame(_))
            | Message::Text(_, crate::novel::Msg::Frame(_)) = message
            {
                self.frame_asked = false;
            }
            let (now, later) = self.app.update(message).into_parts();
            queue.extend(now);
            self.spawn(later);
        }
        self.settle(window, cx);
    }

    fn settle(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        changed();
        let shown = (self.app.screen, self.app.tab().map(|t| t.id));
        if shown != self.shown {
            self.shown = shown;
            ui::scroll::forget_pages();
        }
        self.shell.sync(&self.app, cx);
        self.resubscribe();
        if self.app.autoscrolling().is_some() && !self.frame_asked && self.tx.is_some() {
            self.frame_asked = true;
            let tx = self.tx.clone();
            let root = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let frame = root.update(cx, |root, _| {
                    // Asked for again when a reader is still at it.
                    root.frame_asked = false;
                    root.app.frame(Instant::now())
                });
                if let (Some(tx), Ok(Some(frame))) = (tx, frame) {
                    let _ = tx.unbounded_send(Step::Message(frame));
                }
            });
        }
        cx.notify();
    }

    fn op(&mut self, op: Op, window: &mut Window, cx: &mut Context<Root>) -> Done {
        match op {
            Op::WindowMode => Done::Mode(if window.is_fullscreen() {
                Mode::Fullscreen
            } else {
                Mode::Windowed
            }),
            Op::SetMode(mode) => {
                if window.is_fullscreen() != (mode == Mode::Fullscreen) {
                    window.toggle_fullscreen();
                }
                Done::Nothing
            }
            Op::Drag => {
                window.start_window_move();
                Done::Nothing
            }
            Op::GainFocus => {
                // On a Mac the window alone comes forward only inside hon: a handover from
                // a terminal leaves it behind the terminal unless the app comes forward too.
                cx.activate(true);
                window.activate_window();
                Done::Nothing
            }
            Op::ScaleFactor => Done::Scale(window.scale_factor()),
            Op::Focus(id) => {
                ui::input::focus(&id, window, cx);
                Done::Nothing
            }
            Op::ScrollTo(id, o) => {
                ui::scroll::scroll_to(&id, o.x, o.y, cx);
                Done::Nothing
            }
            Op::ScrollBy(id, o) => {
                ui::scroll::scroll_by(&id, o.x, o.y, cx);
                Done::Nothing
            }
            Op::Run(f) => {
                f(window, cx);
                Done::Nothing
            }
        }
    }

    fn key(&mut self, event: keyboard::Event, window: &mut Window, cx: &mut Context<Root>) {
        if ui::input::typing(window) && !past_typing(&event) {
            return;
        }
        self.steps(vec![Step::Message(Message::Key(event))], window, cx);
    }
}

fn viewport(window: &Window) -> Size {
    let s = window.viewport_size();
    Size::new(f32::from(s.width), f32::from(s.height))
}

/// Whether a key a text field left alone still goes to the app, as iced's fields let it:
/// ⌘ (Ctrl) shortcuts as ⌘W and ⌘1-9, Ctrl+Tab, and every release.
fn past_typing(event: &keyboard::Event) -> bool {
    match event {
        keyboard::Event::KeyReleased { .. } => true,
        keyboard::Event::KeyPressed { key, modifiers } => {
            modifiers.command()
                || (modifiers.control() && key.as_ref() == Key::Named(keyboard::Named::Tab))
        }
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::image::next_frame(window, cx);
        #[cfg(target_os = "macos")]
        crate::drawables::frame(window, cx);
        ui::input::frame();
        let c = theme::colors();
        let background = if theme::glass() && !self.opaque {
            Color::TRANSPARENT
        } else {
            c.bg
        };
        let screen: AnyElement = self.app.view(&self.shell);
        let root = cx.entity().downgrade();
        let on_key = move |event: keyboard::Event| {
            let root = root.clone();
            move |window: &mut Window, cx: &mut gpui::App| {
                if let Some(root) = root.upgrade() {
                    root.update(cx, |r, cx| r.key(event, window, cx));
                }
            }
        };
        let down = on_key.clone();
        let up = on_key;
        let root = ui::text::font_of(div(), theme::BODY)
            .id("root")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .text_color(c.text)
            .text_size(px(16.))
            .line_height(ui::text::line_height())
            .on_key_down(move |e: &KeyDownEvent, window, cx| {
                let event = keyboard::Event::KeyPressed {
                    key: Key::from_keystroke(&e.keystroke),
                    modifiers: e.keystroke.modifiers.into(),
                };
                down(event)(window, cx);
            })
            .on_key_up(move |e: &KeyUpEvent, window, cx| {
                let event = keyboard::Event::KeyReleased {
                    key: Key::from_keystroke(&e.keystroke),
                    modifiers: e.keystroke.modifiers.into(),
                };
                up(event)(window, cx);
            })
            .child(screen)
            .child(window_wide(
                send(Message::MouseBack),
                send(Message::Forward),
                Rc::new(|path, window, cx| send(Message::OpenPath(path, None))(window, cx)),
            ));
        crate::chrome::frame(root.into_any_element(), window)
    }
}

/// Listens for the mouse's back and forward buttons and for dropped files over the whole
/// window, as iced's global listeners did. It's laid over everything else and blocks
/// nothing, so a scrim that keeps the pointer from what's under it (the help, the AniList
/// picker) doesn't keep these from it.
fn window_wide(
    back: Handler,
    forward: Handler,
    dropped: ui::ValueHandler<PathBuf>,
) -> impl IntoElement {
    div()
        .id("window-wide")
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Navigate(NavigationDirection::Back),
            move |_, window, cx| back(window, cx),
        )
        .on_mouse_down(
            MouseButton::Navigate(NavigationDirection::Forward),
            move |_, window, cx| forward(window, cx),
        )
        .on_drop(move |paths: &ExternalPaths, window, cx| {
            for path in paths.paths() {
                dropped(path.clone(), window, cx);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::{past_typing, window_wide};
    use crate::ui::keyboard::{Event, Key, Modifiers, Named};

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::KeyPressed { key, modifiers }
    }

    #[test]
    fn shortcuts_get_past_a_text_field() {
        let command = Modifiers {
            platform: cfg!(target_os = "macos"),
            control: !cfg!(target_os = "macos"),
            ..Modifiers::default()
        };
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let char = |c: &str| Key::Character(c.to_string());
        assert!(past_typing(&press(char("w"), command)), "⌘W closes the tab");
        assert!(past_typing(&press(char("2"), command)), "⌘2 shows a tab");
        assert!(past_typing(&press(Key::Named(Named::Tab), control)));
        assert!(past_typing(&Event::KeyReleased {
            key: char("g"),
            modifiers: Modifiers::default(),
        }));
        assert!(!past_typing(&press(char("j"), Modifiers::default())));
        assert!(!past_typing(&press(char("?"), Modifiers::SHIFT)));
        assert!(!past_typing(&press(
            Key::Named(Named::Escape),
            Modifiers::default()
        )));
        assert!(!past_typing(&press(
            Key::Named(Named::Tab),
            Modifiers::default()
        )));
    }

    /// The back button and a dropped file still reach the app under a scrim that blocks the
    /// pointer, as the help overlay's does.
    #[test]
    fn the_back_button_and_drops_work_under_a_scrim() {
        use std::cell::RefCell;
        use std::path::PathBuf;
        use std::rc::Rc;
        use std::sync::Arc;

        use gpui::{
            AppContext, Context, ExternalPaths, FileDropEvent, HeadlessAppContext,
            InteractiveElement, IntoElement, Modifiers, MouseButton, MouseDownEvent,
            NavigationDirection, ParentElement, PlatformInput, Render, Styled, Window, div, point,
            px,
        };

        #[derive(Default)]
        struct Got {
            back: usize,
            forward: usize,
            dropped: Vec<PathBuf>,
        }
        struct Probe(Rc<RefCell<Got>>);
        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (b, f, d) = (self.0.clone(), self.0.clone(), self.0.clone());
                div()
                    .size_full()
                    .child(div().id("scrim").absolute().inset_0().occlude())
                    .child(window_wide(
                        Rc::new(move |_, _| b.borrow_mut().back += 1),
                        Rc::new(move |_, _| f.borrow_mut().forward += 1),
                        Rc::new(move |p, _, _| d.borrow_mut().dropped.push(p)),
                    ))
            }
        }

        let got = Rc::new(RefCell::new(Got::default()));
        let text = Arc::new(gpui::NoopTextSystem::new());
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
        let probe = Probe(got.clone());
        let window = cx
            .open_window(gpui::size(px(400.), px(300.)), |_, cx| cx.new(|_| probe))
            .unwrap();
        cx.run_until_parked();
        let position = point(px(200.), px(150.));
        let mut send = |input: PlatformInput| {
            cx.update_window(window.into(), |_, window, cx| {
                window.dispatch_event(input, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        // A move first, so the window knows where the pointer is.
        send(PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        for direction in [NavigationDirection::Back, NavigationDirection::Forward] {
            send(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Navigate(direction),
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        }
        let path = PathBuf::from("/tmp/chapter.cbz");
        send(PlatformInput::FileDrop(FileDropEvent::Entered {
            position,
            paths: ExternalPaths(vec![path.clone()].into()),
        }));
        send(PlatformInput::FileDrop(FileDropEvent::Submit { position }));
        let got = got.borrow();
        assert_eq!((got.back, got.forward), (1, 1));
        assert_eq!(got.dropped, [path]);
    }
}
