//! Pictures: covers and banners read from files or downloaded bytes, and pages decoded to
//! pixels by the reader.
//!
//! ```ignore
//! let cover = Picture::from_path(&file);            // decoded when first drawn
//! let page = Picture::from_rgba(w, h, rgba);        // already decoded
//! ui::picture(&cover).w(px(172.)).h(px(244.)).rounded(px(10.)).object_fit(ObjectFit::Cover)
//! ```
//!
//! A picture is only decoded and uploaded once it's on screen or about to be: within a
//! quarter of a window of what its scrollable shows. A page of covers lays out every cover,
//! and gpui's own `img` decodes each as it's laid out and keeps its pixels, so a row
//! scrolled sideways or a grid below the fold would cost as much as the covers in view.
//!
//! A file or bytes picture decodes on gpui's background threads once the frame that first
//! drew it is done, at the biggest size it was drawn in that frame rather than the size it
//! is: a 460 × 690 cover in a 56-point tile keeps 112 × 159 pixels on a Retina screen.
//! Drawn bigger later, it's decoded again at the new size, and the smaller one shows until
//! that's in. The view that drew it redraws once it's ready.
//!
//! gpui keeps a picture's pixels on the CPU for as long as it's drawn, besides the texture,
//! so what's decoded is what's kept. Decoded pictures stay while they're on screen; ones
//! that haven't been drawn for a couple of frames go once they add up to more than
//! [`BUDGET`]. Root counts the frames and trims with [`next_frame`], at the start of every
//! frame, so scrolling through hundreds of covers keeps to the budget.
//!
//! gpui reads those pixels only to upload them, when a picture is painted and has no texture.
//! So they're volatile (`crate::alloc::set_volatile`) but while a picture is painted: macOS
//! leaves them out of the app's memory, and may take them when it runs short. A picture
//! found taken isn't painted, as it would upload zeros: a file or bytes picture is decoded
//! again as a new one is, and a pixel picture is marked [`Picture::purged`] and the handler
//! set with [`when_purged`] runs, for its maker to make it again.
//!
//! A picture that hasn't been drawn for a couple of frames has its texture dropped from the
//! GPU (`window.drop_image`), and keeps its pixels: back on screen, it's uploaded again
//! from them without decoding.
//!
//! A cached view (`.cached(…)`) is drawn from its last paint without asking for its
//! pictures again, so its pictures would look unused. Such a view keeps a [`Held`], and
//! what it drew last stays until it draws again or goes.
//!
//! A pixel picture's texture also goes when the last clone of it is dropped: gpui frees
//! textures of images nobody holds after each batch of events.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::SystemTime;

use gpui::{
    AbsoluteLength, AnyElement, App, Bounds, Corners, CornersRefinement, DevicePixels, Div,
    Element, ElementId, EntityId, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
    ObjectFit, ParentElement, Pixels as Points, Refineable, RenderImage, SharedString, Size, Style,
    StyleRefinement, Styled, Window, div, point, size,
};

use crate::alloc;
use crate::ui::Handler;

/// How many bytes of decoded pictures that aren't on screen are kept for when they're back:
/// about a screenful of covers. A cover decodes again in a few milliseconds.
pub const BUDGET: usize = 16 << 20;
/// How much bigger than its decoded pixels a picture may be drawn before it's decoded again.
const GROW: f32 = 1.15;
/// How much bigger than it's drawn a picture is decoded again, so a window being widened
/// doesn't decode it at every step.
const ROOM: f32 = 1.25;

#[derive(Clone)]
pub enum Picture {
    Path(Arc<Path>, Version),
    Bytes(Arc<Bytes>),
    Rgba(Arc<Pixels>),
}

/// When a file was last written and how long it was, so a file written again is a new
/// picture.
pub type Version = Option<(SystemTime, u64)>;

pub struct Bytes {
    id: u64,
    data: Vec<u8>,
}

/// Decoded pixels, ready for the GPU.
pub struct Pixels {
    image: Arc<RenderImage>,
    width: u32,
    height: u32,
    /// macOS took the pixels: they're zeros now.
    purged: AtomicBool,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

impl Picture {
    /// The file at `path` as it is now. Reads its size and time, so make it when the file
    /// is found or written, not in a view.
    pub fn from_path(path: impl AsRef<Path>) -> Picture {
        let path = path.as_ref();
        let version = std::fs::metadata(path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        Picture::Path(path.into(), version)
    }

    pub fn from_bytes(data: impl Into<Vec<u8>>) -> Picture {
        Picture::Bytes(Arc::new(Bytes {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            data: data.into(),
        }))
    }

    /// `rgba` is `width × height` pixels, four bytes each, red first.
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Picture {
        let image = image::RgbaImage::from_raw(width, height, rgba)
            .unwrap_or_else(|| image::RgbaImage::new(width.max(1), height.max(1)));
        Picture::Rgba(Arc::new(Pixels {
            image: render_image(image),
            width,
            height,
            purged: AtomicBool::new(false),
        }))
    }

    /// Width and height, for pixel pictures.
    pub fn size(&self) -> Option<(u32, u32)> {
        match self {
            Picture::Rgba(p) => Some((p.width, p.height)),
            _ => None,
        }
    }

    /// Whether macOS took this pixel picture's pixels, so it's no longer drawn and needs
    /// making again.
    pub fn purged(&self) -> bool {
        match self {
            Picture::Rgba(p) => p.purged.load(Ordering::Relaxed),
            _ => false,
        }
    }

    fn key(&self) -> Key {
        match self {
            Picture::Path(p, v) => Key::Path(p.clone(), *v),
            Picture::Bytes(b) => Key::Bytes(b.id),
            Picture::Rgba(p) => Key::Rgba(p.image.id.0),
        }
    }
}

#[cfg(test)]
impl Picture {
    /// A pixel picture's pixels.
    pub fn image(&self) -> Option<Arc<RenderImage>> {
        match self {
            Picture::Rgba(p) => Some(p.image.clone()),
            _ => None,
        }
    }

    /// As if painting found its pixels purged.
    pub fn found_purged(&self) {
        if let Picture::Rgba(p) = self {
            p.purged.store(true, Ordering::Relaxed);
        }
    }
}

impl PartialEq for Picture {
    fn eq(&self, other: &Picture) -> bool {
        self.key() == other.key()
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Picture::Path(p, _) => write!(f, "Picture::Path({p:?})"),
            Picture::Bytes(b) => write!(f, "Picture::Bytes({} bytes)", b.data.len()),
            Picture::Rgba(p) => write!(f, "Picture::Rgba({}x{})", p.width, p.height),
        }
    }
}

/// Pixels for gpui, volatile until they're painted.
fn render_image(mut image: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(image)]));
    alloc::set_volatile(pixels(&image));
    image
}

/// The block of `image`'s pixels, for the allocator.
fn pixels(image: &RenderImage) -> &[u8] {
    image.as_bytes(0).unwrap_or_default()
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Key {
    Path(Arc<Path>, Version),
    Bytes(u64),
    Rgba(usize),
}

enum Entry {
    /// Drawn this frame, and decoded once the frame's done, at the biggest it's drawn: a
    /// cover in a tab and in a header decodes once.
    Asked {
        picture: Picture,
        asks: Vec<(Size<u32>, Fit)>,
        waiting: Vec<EntityId>,
    },
    Loading(Vec<EntityId>),
    Ready {
        image: Arc<RenderImage>,
        bytes: usize,
        drawn: u64,
        /// Decoded at the size it is, so it's never decoded bigger.
        whole: bool,
        /// Being decoded again, bigger.
        growing: bool,
    },
    Failed(SharedString),
}

/// What a decode came to: the pixels, and whether they're the picture at its own size.
type Decoded = Result<(Arc<RenderImage>, bool), SharedString>;

/// A picture painted lately, whose texture is on the GPU.
struct OnGpu {
    image: Weak<RenderImage>,
    drawn: u64,
    /// For a file or bytes picture, so a cached view can hold its texture.
    key: Option<Key>,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Entry>,
    /// Every picture painted, by its image, until its texture is dropped.
    on_gpu: HashMap<gpui::ImageId, OnGpu>,
    /// Runs when a pixel picture is found purged.
    when_purged: Option<Handler>,
    frame: u64,
    /// The bytes of every decoded picture, on screen or not.
    total: usize,
    /// What each cached view with a [`Held`] drew in its last render.
    held: HashMap<EntityId, HashSet<Key>>,
    /// Decode on the spot rather than in the background: for screenshots.
    now: bool,
    /// Pictures were asked for this frame, and their decoding starts once it's done.
    asked: bool,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

/// Keeps the pictures a cached view drew while the view lasts, as gpui draws it from its
/// last paint without asking for them again. Make it with the view, from its entity id,
/// and call [`Held::redraw`] at the start of the view's `render`.
pub struct Held(EntityId);

impl Held {
    pub fn new(view: EntityId) -> Held {
        CACHE.with_borrow_mut(|c| c.held.insert(view, HashSet::new()));
        Held(view)
    }

    /// The view draws again: what it drew before is let go, unless it draws it again.
    pub fn redraw(&self) {
        CACHE.with_borrow_mut(|c| {
            if let Some(keys) = c.held.get_mut(&self.0) {
                keys.clear();
            }
        });
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = CACHE.try_with(|c| c.borrow_mut().held.remove(&self.0));
    }
}

/// The element for `picture`. Size it, and set its fit and corners, as any `img`.
pub fn picture(picture: &Picture) -> Art {
    Art {
        frame: div(),
        picture: picture.clone(),
        fit: Fit::Contain,
    }
}

/// A picture, drawn once it's near the screen. Styled as a `div`: the picture fills it.
pub struct Art {
    frame: Div,
    picture: Picture,
    fit: Fit,
}

impl Art {
    pub fn object_fit(mut self, fit: ObjectFit) -> Art {
        self.fit = match fit {
            ObjectFit::Fill => Fit::Fill,
            ObjectFit::Contain => Fit::Contain,
            ObjectFit::Cover => Fit::Cover,
            ObjectFit::ScaleDown => Fit::ScaleDown,
            ObjectFit::None => Fit::Natural,
        };
        self
    }
}

/// gpui's `ObjectFit`, which can't be copied.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fit {
    Fill,
    Contain,
    Cover,
    ScaleDown,
    Natural,
}

impl Fit {
    fn gpui(self) -> ObjectFit {
        match self {
            Fit::Fill => ObjectFit::Fill,
            Fit::Contain => ObjectFit::Contain,
            Fit::Cover => ObjectFit::Cover,
            Fit::ScaleDown => ObjectFit::ScaleDown,
            Fit::Natural => ObjectFit::None,
        }
    }
}

impl Styled for Art {
    fn style(&mut self) -> &mut StyleRefinement {
        self.frame.style()
    }
}

impl IntoElement for Art {
    type Element = AnyElement;

    fn into_element(mut self) -> AnyElement {
        let corners = self.frame.style().corner_radii.clone();
        self.frame
            .child(Paint {
                picture: self.picture,
                fit: self.fit,
                corners,
            })
            .into_any_element()
    }
}

/// Paints a picture over the whole of its parent.
struct Paint {
    picture: Picture,
    fit: Fit,
    corners: CornersRefinement<AbsoluteLength>,
}

impl Element for Paint {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.refine(&StyleRefinement::default().absolute().inset_0().size_full());
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Points>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Points>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if bounds.size.width <= Points::ZERO
            || bounds.size.height <= Points::ZERO
            || !near(bounds, window)
        {
            return;
        }
        let scale = window.scale_factor();
        let want = size(
            (f32::from(bounds.size.width) * scale).ceil() as u32,
            (f32::from(bounds.size.height) * scale).ceil() as u32,
        );
        let mut corners = Corners::<AbsoluteLength>::default();
        corners.refine(&self.corners);
        let corners = corners.to_pixels(window.rem_size());
        if let Picture::Rgba(_) = &self.picture {
            let fit = self.fit;
            paint_part(&self.picture, bounds, corners, window, cx, |image| {
                fit.gpui().get_bounds(bounds, image.size(0))
            });
            return;
        }
        // A picture found purged is forgotten and asked for again: decoded at once while
        // decoding now, else in the background as any new one.
        for _ in 0..2 {
            let Some(Ok(image)) = load(&self.picture, want, self.fit, window, cx) else {
                return;
            };
            let fitted = self.fit.gpui().get_bounds(bounds, image.size(0));
            let key = Some(self.picture.key());
            if paint(bounds, fitted, corners, &image, key.clone(), window) {
                return;
            }
            CACHE.with_borrow_mut(|c| c.forget(key.as_ref().expect("a cached picture")));
            cx.drop_image(image, Some(window));
        }
    }
}

/// Paints a pixel picture into `bounds`, with the picture placed at what `at` gives for
/// its pixels: as `window.paint_image` does, but not once the pixels were purged.
pub fn paint_part(
    picture: &Picture,
    bounds: Bounds<Points>,
    corners: Corners<Points>,
    window: &mut Window,
    cx: &mut App,
    at: impl FnOnce(&RenderImage) -> Bounds<Points>,
) {
    let Picture::Rgba(p) = picture else {
        return;
    };
    if p.purged.load(Ordering::Relaxed) {
        return;
    }
    let image = p.image.clone();
    if paint(bounds, at(&image), corners, &image, None, window) {
        return;
    }
    p.purged.store(true, Ordering::Relaxed);
    cx.drop_image(image, Some(window));
    if let Some(handler) = CACHE.with_borrow(|c| c.when_purged.clone()) {
        window.defer(cx, move |window, cx| handler(window, cx));
    }
}

/// Paints `image` with its pixels taken back for the call, and notes it's on the GPU.
/// False, painting nothing, when macOS purged them.
fn paint(
    bounds: Bounds<Points>,
    fitted: Bounds<Points>,
    corners: Corners<Points>,
    image: &Arc<RenderImage>,
    key: Option<Key>,
    window: &mut Window,
) -> bool {
    // gpui uploads whatever is painted, even where its content mask hides all of it, as the
    // pages and covers kept ready just past the edge of a scrollable. Those stay decoded,
    // and their textures go like those of any picture not drawn lately.
    if !bounds.intersects(&window.content_mask().bounds) {
        return true;
    }
    let bytes = pixels(image);
    if !alloc::set_nonvolatile(bytes) {
        CACHE.with_borrow_mut(|c| c.on_gpu.remove(&image.id));
        return false;
    }
    let _ = window.paint_image(bounds, fitted, corners, image.clone(), 0, false);
    alloc::set_volatile(bytes);
    CACHE.with_borrow_mut(|c| {
        let drawn = c.frame;
        c.on_gpu
            .entry(image.id)
            .and_modify(|g| g.drawn = drawn)
            .or_insert_with(|| OnGpu {
                image: Arc::downgrade(image),
                drawn,
                key,
            });
    });
    true
}

/// What to run when a pixel picture is found purged, as a reader making its pages again.
pub fn when_purged(handler: Handler) {
    CACHE.with_borrow_mut(|c| c.when_purged = Some(handler));
}

/// Whether `bounds` is on screen, or within a quarter of a window of what its scrollable
/// shows.
fn near(bounds: Bounds<Points>, window: &Window) -> bool {
    let shown = window.content_mask().bounds;
    let ahead = window.viewport_size().map(|side| side / 4.);
    let reach = Bounds {
        origin: point(shown.origin.x - ahead.width, shown.origin.y - ahead.height),
        size: size(
            shown.size.width + ahead.width * 2.,
            shown.size.height + ahead.height * 2.,
        ),
    };
    bounds.intersects(&reach)
}

/// How much of the picture, at `have` pixels, drawing it at `want` with `fit` takes.
fn needed(have: Size<DevicePixels>, want: Size<u32>, fit: Fit) -> f32 {
    let (w, h) = (have.width.0.max(1) as f32, have.height.0.max(1) as f32);
    let (x, y) = (want.width as f32 / w, want.height as f32 / h);
    match fit {
        Fit::Cover | Fit::Fill => x.max(y),
        Fit::Contain | Fit::ScaleDown => x.min(y),
        Fit::Natural => 1.0,
    }
}

/// Decodes pictures as they're drawn instead of in the background, so a single frame
/// shows them all.
#[cfg(test)]
pub fn decode_now(on: bool) {
    CACHE.with_borrow_mut(|c| c.now = on);
}

/// Counts a frame, lets go of pictures over the budget, and drops the textures of those not
/// drawn lately. Root calls it at the start of every frame, before anything asks for a
/// picture.
pub fn next_frame(window: &mut Window, cx: &mut App) {
    let dropped = CACHE.with_borrow_mut(|c| {
        c.frame += 1;
        let mut dropped = c.evict();
        for image in &dropped {
            c.on_gpu.remove(&image.id);
        }
        dropped.extend(c.off_gpu());
        dropped
    });
    for image in dropped {
        cx.drop_image(image, Some(window));
    }
}

fn load(
    picture: &Picture,
    want: Size<u32>,
    fit: Fit,
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, SharedString>> {
    let key = picture.key();
    let view = window.current_view();
    let mut grow = false;
    let now = CACHE.with_borrow_mut(|c| {
        let frame = c.frame;
        if let Some(keys) = c.held.get_mut(&view) {
            keys.insert(key.clone());
        }
        match c.entries.get_mut(&key) {
            Some(Entry::Ready {
                image,
                drawn,
                whole,
                growing,
                ..
            }) => {
                *drawn = frame;
                if !*whole && !*growing && needed(image.size(0), want, fit) > GROW {
                    *growing = true;
                    grow = true;
                }
                Some(Some(Ok(image.clone())))
            }
            Some(Entry::Failed(e)) => Some(Some(Err(e.clone()))),
            Some(Entry::Asked { asks, waiting, .. }) => {
                asks.push((want, fit));
                if !waiting.contains(&view) {
                    waiting.push(view);
                }
                Some(None)
            }
            Some(Entry::Loading(waiting)) => {
                if !waiting.contains(&view) {
                    waiting.push(view);
                }
                Some(None)
            }
            None if c.now => None,
            None => {
                let entry = Entry::Asked {
                    picture: picture.clone(),
                    asks: vec![(want, fit)],
                    waiting: vec![view],
                };
                c.entries.insert(key.clone(), entry);
                if !std::mem::replace(&mut c.asked, true) {
                    cx.defer(start);
                }
                Some(None)
            }
        }
    });
    if grow {
        let want = want.map(|side| (side as f32 * ROOM).ceil() as u32);
        let source = picture.clone();
        let job = cx
            .background_executor()
            .spawn(async move { decode(&source, &[(want, fit)]) });
        cx.spawn(async move |cx| {
            let decoded = job.await;
            cx.update(|cx| grown(&key, decoded, view, cx));
        })
        .detach();
        return now.flatten();
    }
    if let Some(found) = now {
        return found;
    }
    let decoded = decode(picture, &[(want, fit)]);
    store(&key, decoded.clone(), cx);
    Some(decoded.map(|(image, _)| image))
}

/// Starts decoding the pictures asked for in the frame just drawn.
fn start(cx: &mut App) {
    let jobs = CACHE.with_borrow_mut(|c| {
        c.asked = false;
        let mut jobs = Vec::new();
        for (key, entry) in &mut c.entries {
            if let Entry::Asked { .. } = entry
                && let Entry::Asked {
                    picture,
                    asks,
                    waiting,
                } = std::mem::replace(entry, Entry::Loading(Vec::new()))
            {
                *entry = Entry::Loading(waiting);
                jobs.push((key.clone(), picture, asks));
            }
        }
        jobs
    });
    for (key, picture, asks) in jobs {
        let job = cx
            .background_executor()
            .spawn(async move { decode(&picture, &asks) });
        cx.spawn(async move |cx| {
            let decoded = job.await;
            cx.update(|cx| store(&key, decoded, cx));
        })
        .detach();
    }
}

fn store(key: &Key, decoded: Decoded, cx: &mut App) {
    let waiting = CACHE.with_borrow_mut(|c| c.store(key, decoded));
    for view in waiting {
        cx.notify(view);
    }
}

/// Swaps in the bigger pixels of a picture drawn bigger, and lets the smaller ones go.
fn grown(key: &Key, decoded: Decoded, view: EntityId, cx: &mut App) {
    let Some(old) = CACHE.with_borrow_mut(|c| c.grown(key, decoded)) else {
        return;
    };
    cx.drop_image(old, None);
    cx.notify(view);
}

impl Cache {
    /// Keeps what a decode came to, and says which views were waiting for it.
    fn store(&mut self, key: &Key, decoded: Decoded) -> Vec<EntityId> {
        let entry = match decoded {
            Ok((image, whole)) => {
                let bytes = image.as_bytes(0).map_or(0, <[u8]>::len);
                self.total += bytes;
                Entry::Ready {
                    image,
                    bytes,
                    drawn: self.frame,
                    whole,
                    growing: false,
                }
            }
            Err(e) => Entry::Failed(e),
        };
        match self.entries.insert(key.clone(), entry) {
            Some(Entry::Loading(waiting) | Entry::Asked { waiting, .. }) => waiting,
            Some(Entry::Ready { bytes, .. }) => {
                self.total -= bytes;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Puts bigger pixels in place of a kept picture's, and hands back the old ones. Nothing
    /// when the picture went meanwhile, or didn't decode again; then it isn't tried again.
    fn grown(&mut self, key: &Key, decoded: Decoded) -> Option<Arc<RenderImage>> {
        let Some(Entry::Ready {
            image,
            bytes,
            whole,
            growing,
            ..
        }) = self.entries.get_mut(key)
        else {
            return None;
        };
        let (bigger, all) = decoded.ok()?;
        let more = bigger.as_bytes(0).map_or(0, <[u8]>::len);
        self.total = self.total - *bytes + more;
        *bytes = more;
        *whole = all;
        *growing = false;
        Some(std::mem::replace(image, bigger))
    }

    /// Lets go of a picture whose pixels were purged.
    fn forget(&mut self, key: &Key) {
        if let Some(Entry::Ready { bytes, .. }) = self.entries.get(key) {
            self.total -= bytes;
            self.entries.remove(key);
        }
    }

    /// Takes the pictures not drawn in the last two frames off the GPU, but those a cached
    /// view holds, which gpui draws from their textures. Their pixels stay.
    fn off_gpu(&mut self) -> Vec<Arc<RenderImage>> {
        let recent = self.frame.saturating_sub(2);
        let held: HashSet<&Key> = self.held.values().flatten().collect();
        let mut out = Vec::new();
        self.on_gpu.retain(|_, g| {
            if g.drawn >= recent || g.key.as_ref().is_some_and(|k| held.contains(k)) {
                return true;
            }
            out.extend(g.image.upgrade());
            false
        });
        out
    }

    /// Takes out the pictures longest unused until those off screen fit in [`BUDGET`]:
    /// those not drawn in the last two frames and not held by a cached view.
    fn evict(&mut self) -> Vec<Arc<RenderImage>> {
        if self.total <= BUDGET {
            return Vec::new();
        }
        let recent = self.frame.saturating_sub(2);
        let held: HashSet<&Key> = self.held.values().flatten().collect();
        let mut idle: Vec<(u64, Key, usize)> = self
            .entries
            .iter()
            .filter_map(|(k, e)| match e {
                Entry::Ready { drawn, bytes, .. } if *drawn < recent && !held.contains(k) => {
                    Some((*drawn, k.clone(), *bytes))
                }
                _ => None,
            })
            .collect();
        let mut over = idle.iter().map(|i| i.2).sum::<usize>();
        if over <= BUDGET {
            return Vec::new();
        }
        idle.sort_by_key(|i| i.0);
        let mut out = Vec::new();
        for (_, key, bytes) in idle {
            if over <= BUDGET {
                break;
            }
            if let Some(Entry::Ready { image, .. }) = self.entries.remove(&key) {
                out.push(image);
                self.total -= bytes;
            }
            over -= bytes;
        }
        out
    }

    /// The bytes of decoded pictures that are neither drawn lately nor held.
    #[cfg(test)]
    fn idle(&self) -> usize {
        let recent = self.frame.saturating_sub(2);
        let held: HashSet<&Key> = self.held.values().flatten().collect();
        self.entries
            .iter()
            .filter_map(|(k, e)| match e {
                Entry::Ready { drawn, bytes, .. } if *drawn < recent && !held.contains(k) => {
                    Some(*bytes)
                }
                _ => None,
            })
            .sum()
    }
}

/// Goes by what's in the file: a novel's pictures are kept without an extension.
fn open(path: &Path) -> image::ImageResult<image::DynamicImage> {
    image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()
}

/// Decodes `picture` at the size it's drawn: the biggest of `asks`, each pixels wanted with a
/// fit, or its own size when that's smaller. Says whether it's at its own size.
fn decode(picture: &Picture, asks: &[(Size<u32>, Fit)]) -> Decoded {
    let decoded = match picture {
        Picture::Path(p, _) => open(p).map_err(|e| format!("{}: {e}", p.display())),
        Picture::Bytes(b) => image::load_from_memory(&b.data).map_err(|e| e.to_string()),
        Picture::Rgba(p) => return Ok((p.image.clone(), true)),
    }
    .map_err(SharedString::from)?;
    let own = size(
        DevicePixels(decoded.width() as i32),
        DevicePixels(decoded.height() as i32),
    );
    let scale = asks
        .iter()
        .map(|&(want, fit)| needed(own, want, fit))
        .fold(0.0, f32::max);
    let width = (decoded.width() as f32 * scale).ceil() as u32;
    let (image, whole) = if scale < 1.0 && width < decoded.width() {
        let small = crate::look::shrink(decoded, width)
            .map_err(|e| SharedString::from(format!("{e:#}")))?;
        (small, false)
    } else {
        (decoded, true)
    };
    Ok((render_image(image.into_rgba8()), whole))
}

/// For tests: the bytes decoded and kept, those of them off screen, and the image of
/// `picture` if it's decoded and kept.
#[cfg(test)]
pub fn kept(picture: &Picture) -> (usize, usize, Option<Arc<RenderImage>>) {
    CACHE.with_borrow(|c| {
        let image = match c.entries.get(&picture.key()) {
            Some(Entry::Ready { image, .. }) => Some(image.clone()),
            _ => None,
        };
        (c.total, c.idle(), image)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_equal_by_source() {
        assert_eq!(Picture::from_path("/a.png"), Picture::from_path("/a.png"));
        assert_ne!(Picture::from_path("/a.png"), Picture::from_path("/b.png"));
        let bytes = Picture::from_bytes(vec![1, 2]);
        assert_eq!(bytes, bytes.clone());
        assert_ne!(bytes, Picture::from_bytes(vec![1, 2]));
        let px = Picture::from_rgba(1, 1, vec![255, 0, 0, 255]);
        assert_eq!(px.size(), Some((1, 1)));
        assert_eq!(px, px.clone());
    }

    #[test]
    fn a_file_written_again_is_a_new_picture() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cover.png");
        let missing = Picture::from_path(&file);
        image::RgbaImage::new(2, 2).save(&file).unwrap();
        let first = Picture::from_path(&file);
        assert_ne!(
            missing, first,
            "a cover that failed is read again once it's there"
        );
        assert_eq!(first, Picture::from_path(&file));
        image::RgbaImage::new(3, 3).save(&file).unwrap();
        assert_ne!(first, Picture::from_path(&file));
    }

    #[test]
    fn a_file_needs_no_extension() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("7");
        image::RgbaImage::new(3, 2)
            .save_with_format(&file, image::ImageFormat::Png)
            .unwrap();
        let ask = (size(3, 2), Fit::Contain);
        let (image, _) = decode(&Picture::from_path(&file), &[ask]).unwrap();
        assert_eq!(image.size(0), size(DevicePixels(3), DevicePixels(2)));
    }

    fn image(side: u32) -> Arc<RenderImage> {
        render_image(image::RgbaImage::new(side, side))
    }

    #[test]
    fn off_screen_pictures_go_oldest_first_and_held_ones_stay() {
        let mut c = Cache::default();
        let mib = 512; // 512 × 512 × 4 bytes
        let held_key = Key::Bytes(0);
        let view = EntityId::from(1u64);
        c.held.insert(view, HashSet::from([held_key.clone()]));
        c.store(&held_key, Ok((image(mib), false)));
        for i in 1..=100u64 {
            c.frame += 1;
            c.store(&Key::Bytes(i), Ok((image(mib), false)));
            let evicted = c.evict();
            assert!(c.idle() <= BUDGET, "{} idle after {i}", c.idle());
            for image in &evicted {
                assert_eq!(image.as_bytes(0).map(<[u8]>::len), Some(1 << 20));
            }
        }
        assert!(c.entries.contains_key(&held_key), "a held picture stayed");
        assert!(!c.entries.contains_key(&Key::Bytes(1)), "the oldest went");
        assert!(
            c.entries.contains_key(&Key::Bytes(100)),
            "the newest stayed"
        );
        assert_eq!(c.total, c.entries.len() << 20);
    }
}
