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
//! they're on screen; ones that haven't been drawn for a while go once they add up to more
//! than [`BUDGET`], and their textures are dropped from the GPU (`window.drop_image`).
//! Pixel pictures free their texture when the last clone of them is dropped.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{App, EntityId, ImageCacheError, ImageSource, Img, RenderImage, SharedString, Window};

/// How many bytes of decoded pictures that aren't on screen are kept for when they're back.
pub const BUDGET: usize = 48 << 20;

#[derive(Clone)]
pub enum Picture {
    Path(Arc<Path>),
    Bytes(Arc<Bytes>),
    Rgba(Arc<Pixels>),
}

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

/// Textures of dropped pixel pictures, for the window to free.
static DROPPED: Mutex<Vec<Arc<RenderImage>>> = Mutex::new(Vec::new());

impl Drop for Pixels {
    fn drop(&mut self) {
        DROPPED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(self.image.clone());
    }
}

impl Picture {
    pub fn from_path(path: impl AsRef<Path>) -> Picture {
        Picture::Path(path.as_ref().into())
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
            Picture::Path(p) => Key::Path(p.clone()),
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
            Picture::Path(p) => write!(f, "Picture::Path({p:?})"),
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
    Path(Arc<Path>),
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
    /// Decode on the spot rather than in the background: for screenshots.
    now: bool,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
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
pub fn decode_now(on: bool) {
    CACHE.with_borrow_mut(|c| c.now = on);
}

/// Counts a frame. Pictures not drawn for a couple of frames can go once over budget.
pub fn next_frame() {
    CACHE.with_borrow_mut(|c| c.frame += 1);
}

fn load(
    picture: &Picture,
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
    let key = picture.key();
    let now = CACHE.with_borrow_mut(|c| {
        let frame = c.frame;
        match c.entries.get_mut(&key) {
            Some(Entry::Ready { image, drawn, .. }) => {
                *drawn = frame;
                Some(Some(Ok(image.clone())))
            }
            Some(Entry::Failed(e)) => Some(Some(Err(ImageCacheError::Asset(e.clone())))),
            Some(Entry::Loading(waiting)) => {
                let view = window.current_view();
                if !waiting.contains(&view) {
                    waiting.push(view);
                }
                Some(None)
            }
            None => {
                if !c.now {
                    c.entries
                        .insert(key.clone(), Entry::Loading(vec![window.current_view()]));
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
    let waiting = CACHE.with_borrow_mut(|c| {
        let frame = c.frame;
        let entry = match decoded {
            Ok(image) => {
                let bytes = image.as_bytes(0).map_or(0, <[u8]>::len);
                Entry::Ready {
                    image,
                    bytes,
                    drawn: frame,
                }
            }
            Err(e) => Entry::Failed(e),
        };
        match c.entries.insert(key.clone(), entry) {
            Some(Entry::Loading(waiting)) => waiting,
            _ => Vec::new(),
        }
    });
    for view in waiting {
        cx.notify(view);
    }
}

fn decode(picture: &Picture) -> Result<Arc<RenderImage>, SharedString> {
    let decoded = match picture {
        Picture::Path(p) => image::open(p).map_err(|e| format!("{}: {e}", p.display())),
        Picture::Bytes(b) => image::load_from_memory(&b.data).map_err(|e| e.to_string()),
        Picture::Rgba(p) => return Ok(p.image.clone()),
    };
    decoded
        .map(|image| render_image(image.into_rgba8()))
        .map_err(SharedString::from)
}

/// Frees the textures of pictures that are gone, and of decoded ones off screen once they
/// add up to more than [`BUDGET`]. Returns whether any texture was freed: anything cached
/// that drew one must draw again (`window.refresh()`).
pub fn trim(window: &mut Window, cx: &mut App) -> bool {
    let dropped: Vec<_> = std::mem::take(&mut *DROPPED.lock().unwrap_or_else(|e| e.into_inner()));
    let mut freed = !dropped.is_empty();
    for image in dropped {
        cx.drop_image(image, Some(window));
    }
    let evicted = CACHE.with_borrow_mut(|c| {
        let recent = c.frame.saturating_sub(2);
        let mut idle: Vec<(u64, Key, usize)> = c
            .entries
            .iter()
            .filter_map(|(k, e)| match e {
                Entry::Ready { drawn, bytes, .. } if *drawn < recent => {
                    Some((*drawn, k.clone(), *bytes))
                }
                _ => None,
            })
            .collect();
        let mut total: usize = idle.iter().map(|i| i.2).sum();
        if total <= BUDGET {
            return Vec::new();
        }
        idle.sort_by_key(|i| i.0);
        let mut out = Vec::new();
        for (_, key, bytes) in idle {
            if total <= BUDGET {
                break;
            }
            if let Some(Entry::Ready { image, .. }) = c.entries.remove(&key) {
                out.push(image);
            }
            total -= bytes;
        }
        out
    });
    freed |= !evicted.is_empty();
    for image in evicted {
        cx.drop_image(image, Some(window));
    }
    freed
}

/// Forgets pictures that are gone without a window to free their textures in: for tests.
pub fn forget_dropped() {
    DROPPED.lock().unwrap_or_else(|e| e.into_inner()).clear();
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
}
