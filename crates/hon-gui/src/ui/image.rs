//! Pictures: covers and banners read from files or downloaded bytes, and pages decoded to
//! pixels by the reader.
//!
//! ```ignore
//! let cover = Picture::from_path(&file);            // decoded when first drawn
//! let page = Picture::from_rgba(w, h, rgba);        // already decoded
//! ui::picture(&cover).w(px(172.)).h(px(244.)).rounded(px(10.)).object_fit(ObjectFit::Cover)
//! ```
//!
//! A file or bytes picture decodes on gpui's background threads the first time it's drawn,
//! and the view that drew it redraws once it's ready. Decoded pictures are kept while
//! they're on screen; ones that haven't been drawn for a couple of frames go once they add
//! up to more than [`BUDGET`], and their textures are dropped from the GPU
//! (`window.drop_image`). Root counts the frames and trims with [`next_frame`], at the
//! start of every frame, so scrolling through hundreds of covers keeps to the budget.
//!
//! A cached view (`.cached(…)`) is drawn from its last paint without asking for its
//! pictures again, so its pictures would look unused. Such a view keeps a [`Held`], and
//! what it drew last stays until it draws again or goes.
//!
//! A pixel picture's texture goes when the last clone of it is dropped: gpui frees textures
//! of images nobody holds after each batch of events.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use gpui::{App, EntityId, ImageCacheError, ImageSource, Img, RenderImage, SharedString, Window};

/// How many bytes of decoded pictures that aren't on screen are kept for when they're back.
pub const BUDGET: usize = 48 << 20;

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
        }))
    }

    /// Width and height, for pixel pictures.
    pub fn size(&self) -> Option<(u32, u32)> {
        match self {
            Picture::Rgba(p) => Some((p.width, p.height)),
            _ => None,
        }
    }

    /// The decoded pixels of a pixel picture, for painting part of it.
    pub fn render_image(&self) -> Option<Arc<RenderImage>> {
        match self {
            Picture::Rgba(p) => Some(p.image.clone()),
            _ => None,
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

fn render_image(mut image: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Key {
    Path(Arc<Path>, Version),
    Bytes(u64),
    Rgba(usize),
}

enum Entry {
    Loading(Vec<EntityId>),
    Ready {
        image: Arc<RenderImage>,
        bytes: usize,
        drawn: u64,
    },
    Failed(SharedString),
}

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Entry>,
    frame: u64,
    /// The bytes of every decoded picture, on screen or not.
    total: usize,
    /// What each cached view with a [`Held`] drew in its last render.
    held: HashMap<EntityId, HashSet<Key>>,
    /// Decode on the spot rather than in the background: for screenshots.
    now: bool,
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
pub fn picture(picture: &Picture) -> Img {
    if let Picture::Rgba(p) = picture {
        return gpui::img(ImageSource::Render(p.image.clone()));
    }
    let picture = picture.clone();
    gpui::img(ImageSource::Custom(Arc::new(move |window, cx| {
        load(&picture, window, cx)
    })))
}

/// Decodes pictures as they're drawn instead of in the background, so a single frame
/// shows them all.
#[cfg(test)]
pub fn decode_now(on: bool) {
    CACHE.with_borrow_mut(|c| c.now = on);
}

/// Counts a frame and lets go of pictures over the budget. Root calls it at the start of
/// every frame, before anything asks for a picture.
pub fn next_frame(window: &mut Window, cx: &mut App) {
    let evicted = CACHE.with_borrow_mut(|c| {
        c.frame += 1;
        c.evict()
    });
    for image in evicted {
        cx.drop_image(image, Some(window));
    }
}

fn load(
    picture: &Picture,
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
    let key = picture.key();
    let view = window.current_view();
    let now = CACHE.with_borrow_mut(|c| {
        let frame = c.frame;
        if let Some(keys) = c.held.get_mut(&view) {
            keys.insert(key.clone());
        }
        match c.entries.get_mut(&key) {
            Some(Entry::Ready { image, drawn, .. }) => {
                *drawn = frame;
                Some(Some(Ok(image.clone())))
            }
            Some(Entry::Failed(e)) => Some(Some(Err(ImageCacheError::Asset(e.clone())))),
            Some(Entry::Loading(waiting)) => {
                if !waiting.contains(&view) {
                    waiting.push(view);
                }
                Some(None)
            }
            None => {
                if !c.now {
                    c.entries.insert(key.clone(), Entry::Loading(vec![view]));
                }
                None
            }
        }
    });
    if let Some(found) = now {
        return found;
    }
    let source = picture.clone();
    if CACHE.with_borrow(|c| c.now) {
        let decoded = decode(&source);
        store(&key, decoded.clone(), cx);
        return Some(decoded.map_err(ImageCacheError::Asset));
    }
    let job = cx
        .background_executor()
        .spawn(async move { decode(&source) });
    cx.spawn(async move |cx| {
        let decoded = job.await;
        cx.update(|cx| store(&key, decoded, cx));
    })
    .detach();
    None
}

fn store(key: &Key, decoded: Result<Arc<RenderImage>, SharedString>, cx: &mut App) {
    let waiting = CACHE.with_borrow_mut(|c| c.store(key, decoded));
    for view in waiting {
        cx.notify(view);
    }
}

impl Cache {
    /// Keeps what a decode came to, and says which views were waiting for it.
    fn store(
        &mut self,
        key: &Key,
        decoded: Result<Arc<RenderImage>, SharedString>,
    ) -> Vec<EntityId> {
        let entry = match decoded {
            Ok(image) => {
                let bytes = image.as_bytes(0).map_or(0, <[u8]>::len);
                self.total += bytes;
                Entry::Ready {
                    image,
                    bytes,
                    drawn: self.frame,
                }
            }
            Err(e) => Entry::Failed(e),
        };
        match self.entries.insert(key.clone(), entry) {
            Some(Entry::Loading(waiting)) => waiting,
            Some(Entry::Ready { bytes, .. }) => {
                self.total -= bytes;
                Vec::new()
            }
            _ => Vec::new(),
        }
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

fn decode(picture: &Picture) -> Result<Arc<RenderImage>, SharedString> {
    let decoded = match picture {
        Picture::Path(p, _) => image::open(p).map_err(|e| format!("{}: {e}", p.display())),
        Picture::Bytes(b) => image::load_from_memory(&b.data).map_err(|e| e.to_string()),
        Picture::Rgba(p) => return Ok(p.image.clone()),
    };
    decoded
        .map(|image| render_image(image.into_rgba8()))
        .map_err(SharedString::from)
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
        c.store(&held_key, Ok(image(mib)));
        for i in 1..=100u64 {
            c.frame += 1;
            c.store(&Key::Bytes(i), Ok(image(mib)));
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
