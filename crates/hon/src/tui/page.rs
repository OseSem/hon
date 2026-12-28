//! A page as the reader keeps it: compressed, the way the source sent it. Decoded, a page
//! takes ten times the memory or more, so only the one being drawn is, and not for long.

use std::io::Cursor;

use fast_image_resize::images::Image as Resized;
use fast_image_resize::{FilterType, IntoImageView, ResizeAlg, ResizeOptions, Resizer};
use image::{DynamicImage, GrayImage, ImageReader, ImageResult, RgbImage, RgbaImage};
use ratatui::layout::Size;
use ratatui_image::FontSize;

/// Pages at least this many times taller than wide are long strips (webtoons).
const STRIP_RATIO: u32 = 2;

#[derive(Debug)]
pub struct Page {
    bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Page {
    /// Reads only the image's header; broken pixels come to light in [`Page::decode`].
    pub fn new(mut bytes: Vec<u8>) -> ImageResult<Page> {
        let (width, height) = ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()?
            .into_dimensions()?;
        bytes.shrink_to_fit();
        Ok(Page {
            bytes,
            width,
            height,
        })
    }

    pub fn decode(&self) -> ImageResult<DynamicImage> {
        image::load_from_memory(&self.bytes)
    }

    pub fn is_strip(&self) -> bool {
        self.height >= self.width.saturating_mul(STRIP_RATIO).max(1)
    }
}

/// A page scaled for the screen.
pub struct Scaled {
    /// 8-bit grey, RGB or RGBA.
    image: DynamicImage,
    /// The cells it covers.
    pub size: Size,
    /// Those cells in pixels: the image, and a transparent rim right and below.
    pub width: u32,
    pub height: u32,
}

impl Scaled {
    /// Scales `image` to the largest size that fits `area`.
    pub fn new(image: DynamicImage, font: FontSize, area: Size) -> anyhow::Result<Scaled> {
        let (cell_w, cell_h) = (u32::from(font.width), u32::from(font.height));
        let (width, height) = fit(
            (image.width(), image.height()),
            (
                u32::from(area.width) * cell_w,
                u32::from(area.height) * cell_h,
            ),
        );
        let image = scale(image, width, height)?;
        let size = Size::new(
            width.div_ceil(cell_w) as u16,
            height.div_ceil(cell_h) as u16,
        );
        Ok(Scaled {
            image,
            size,
            width: u32::from(size.width) * cell_w,
            height: u32::from(size.height) * cell_h,
        })
    }

    /// Appends row `y` as RGBA, rim included.
    pub fn push_row(&self, y: usize, out: &mut Vec<u8>) {
        let (image, width) = (&self.image, self.width as usize);
        let end = out.len() + width * 4;
        let row = image.width() as usize;
        if y < image.height() as usize {
            match image {
                DynamicImage::ImageLuma8(i) => {
                    let row = &i.as_raw()[y * row..][..row];
                    out.extend(row.iter().flat_map(|&l| [l, l, l, 255]));
                }
                DynamicImage::ImageRgb8(i) => {
                    let row = &i.as_raw()[y * row * 3..][..row * 3];
                    out.extend(
                        row.as_chunks()
                            .0
                            .iter()
                            .flat_map(|&[r, g, b]| [r, g, b, 255]),
                    );
                }
                DynamicImage::ImageRgba8(i) => {
                    out.extend_from_slice(&i.as_raw()[y * row * 4..][..row * 4]);
                }
                _ => unreachable!("`scale` leaves only 8-bit grey, RGB and RGBA"),
            }
        }
        out.resize(end, 0);
    }

    /// The page with its rim.
    pub fn into_image(self) -> DynamicImage {
        if (self.image.width(), self.image.height()) == (self.width, self.height) {
            return self.image;
        }
        let mut pixels = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        for y in 0..self.height as usize {
            self.push_row(y, &mut pixels);
        }
        RgbaImage::from_raw(self.width, self.height, pixels)
            .expect("a row for each of its rows")
            .into()
    }
}

/// The largest size with the shape of `from` that fits `into`.
fn fit(from: (u32, u32), into: (u32, u32)) -> (u32, u32) {
    let (w, h) = (f64::from(from.0.max(1)), f64::from(from.1.max(1)));
    let ratio = (f64::from(into.0) / w).min(f64::from(into.1) / h);
    let side = |s: f64, max: u32| ((s * ratio).round() as u32).clamp(1, max.max(1));
    (side(w, into.0), side(h, into.1))
}

/// Scales to exactly `width`×`height`, in 8-bit grey, RGB or RGBA.
fn scale(image: DynamicImage, width: u32, height: u32) -> anyhow::Result<DynamicImage> {
    let image = match image {
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_) => {
            image
        }
        other if other.color().has_alpha() => DynamicImage::ImageRgba8(other.into_rgba8()),
        other if other.color().has_color() => DynamicImage::ImageRgb8(other.into_rgb8()),
        other => DynamicImage::ImageLuma8(other.into_luma8()),
    };
    if (image.width(), image.height()) == (width, height) {
        return Ok(image);
    }
    let pixels = image
        .pixel_type()
        .ok_or_else(|| anyhow::anyhow!("can't scale this kind of image"))?;
    let mut to = Resized::new(width, height, pixels);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    Resizer::new().resize(&image, &mut to, &options)?;
    let scaled = to.into_vec();
    match image {
        DynamicImage::ImageLuma8(_) => {
            GrayImage::from_raw(width, height, scaled).map(DynamicImage::ImageLuma8)
        }
        DynamicImage::ImageRgb8(_) => {
            RgbImage::from_raw(width, height, scaled).map(DynamicImage::ImageRgb8)
        }
        _ => RgbaImage::from_raw(width, height, scaled).map(DynamicImage::ImageRgba8),
    }
    .ok_or_else(|| anyhow::anyhow!("the scaled page has the wrong size"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: FontSize = FontSize {
        width: 10,
        height: 20,
    };

    #[test]
    fn a_page_fills_the_area_one_way_and_gets_a_clear_rim_the_other() {
        let white = GrayImage::from_pixel(100, 200, image::Luma([255]));
        // 3 rows of 20 px: 30 px wide fits 3 cells, 33 px doesn't.
        let exact = Scaled::new(white.into(), FONT, Size::new(8, 3)).unwrap();
        assert_eq!((exact.size, exact.width), (Size::new(3, 3), 30));

        let wider = GrayImage::from_pixel(110, 200, image::Luma([255]));
        let page = Scaled::new(wider.into(), FONT, Size::new(8, 3)).unwrap();
        assert_eq!(
            (page.size, page.width, page.height),
            (Size::new(4, 3), 40, 60)
        );
        let image = page.into_image().into_rgba8();
        assert_eq!(image.dimensions(), (40, 60));
        for (x, _, pixel) in image.enumerate_pixels() {
            let expected = if x < 33 { [255; 4] } else { [0; 4] };
            assert_eq!(pixel.0, expected, "column {x}");
        }
    }

    #[test]
    fn every_kind_of_image_can_be_scaled() {
        for image in [
            DynamicImage::new_luma8(9, 9),
            DynamicImage::new_luma_a8(9, 9),
            DynamicImage::new_rgb8(9, 9),
            DynamicImage::new_rgba8(9, 9),
            DynamicImage::new_luma16(9, 9),
            DynamicImage::new_luma_a16(9, 9),
            DynamicImage::new_rgb16(9, 9),
            DynamicImage::new_rgba16(9, 9),
            DynamicImage::new_rgb32f(9, 9),
            DynamicImage::new_rgba32f(9, 9),
        ] {
            let page = Scaled::new(image, FONT, Size::new(4, 4)).unwrap();
            let mut row = Vec::new();
            page.push_row(0, &mut row);
            assert_eq!(row.len(), 40 * 4);
        }
    }

    #[test]
    fn extreme_shapes_keep_at_least_a_pixel() {
        for (w, h) in [(1, 9000), (9000, 1)] {
            let page = Scaled::new(DynamicImage::new_rgb8(w, h), FONT, Size::new(4, 4)).unwrap();
            assert!(page.size.width >= 1 && page.size.height >= 1);
            assert!(page.size.width <= 4 && page.size.height <= 4);
        }
    }

    #[test]
    fn a_page_that_is_no_image_is_refused() {
        let e = Page::new(b"<html>".to_vec()).unwrap_err();
        assert!(
            e.to_string().contains("format could not be determined"),
            "{e}"
        );
    }
}
