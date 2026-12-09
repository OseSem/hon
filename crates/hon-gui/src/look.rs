//! What's done to a page's pixels before it's shown: white or black margins cropped, then
//! contrast, greyscale and invert. Brightness and warmth are drawn over the page instead,
//! so they change without decoding again.

use anyhow::Context;
use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, IntoImageView, ResizeAlg, ResizeOptions, Resizer};
use image::{DynamicImage, GenericImageView, GrayImage, RgbImage, RgbaImage, imageops};

/// The pixel changes that need a page decoded again when they change.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Look {
    pub crop: bool,
    /// -1 (flat) to 1 (punchy); 0 leaves the page as it is.
    pub contrast: f32,
    pub greyscale: bool,
    pub invert: bool,
}

/// How far a margin pixel's brightness may stray from the corners' and still be margin.
const TOLERANCE: i32 = 28;
/// The share of a row or column that must be margin for it to be cropped.
const BLANK: f32 = 0.995;
/// Cropping never takes more than this share of a side away.
const KEEP: f32 = 0.6;

/// The part of a page inside its plain white or black margins, as (x, y, width, height).
/// `None` when the page has no such margins, or cropping would take most of it away.
pub fn content_box(img: &DynamicImage) -> Option<(u32, u32, u32, u32)> {
    let grey = img.to_luma8();
    let (w, h) = grey.dimensions();
    if w < 16 || h < 16 {
        return None;
    }
    let corners = [
        grey.get_pixel(0, 0)[0],
        grey.get_pixel(w - 1, 0)[0],
        grey.get_pixel(0, h - 1)[0],
        grey.get_pixel(w - 1, h - 1)[0],
    ];
    let reference = corners.iter().map(|&c| c as i32).sum::<i32>() / 4;
    // Only paper white and ink black count as margins, not artwork running to the edge.
    if (40..=215).contains(&reference) {
        return None;
    }
    let plain = |x: u32, y: u32| (grey.get_pixel(x, y)[0] as i32 - reference).abs() <= TOLERANCE;
    let row_blank = |y: u32| (0..w).filter(|&x| plain(x, y)).count() as f32 >= w as f32 * BLANK;
    let col_blank = |x: u32| (0..h).filter(|&y| plain(x, y)).count() as f32 >= h as f32 * BLANK;

    let top = (0..h).find(|&y| !row_blank(y))?;
    let bottom = (0..h).rev().find(|&y| !row_blank(y))?;
    let left = (0..w).find(|&x| !col_blank(x))?;
    let right = (0..w).rev().find(|&x| !col_blank(x))?;
    // A few pixels of margin back, so lines at the edge aren't shaved.
    let pad = 2;
    let (x0, y0) = (left.saturating_sub(pad), top.saturating_sub(pad));
    let (x1, y1) = ((right + pad).min(w - 1), (bottom + pad).min(h - 1));
    let (cw, ch) = (x1 - x0 + 1, y1 - y0 + 1);
    if (cw as f32) < w as f32 * (1.0 - KEEP) || (ch as f32) < h as f32 * (1.0 - KEEP) {
        return None;
    }
    if (x0, y0, cw, ch) == (0, 0, w, h) {
        return None;
    }
    Some((x0, y0, cw, ch))
}

/// Decodes a page: margins cropped when asked, scaled down to `max_width` when wider, then
/// the colour changes.
pub fn render(bytes: &[u8], max_width: u32, look: Look) -> anyhow::Result<RgbaImage> {
    let mut img = image::load_from_memory(bytes)?;
    if look.crop
        && let Some((x, y, w, h)) = content_box(&img)
    {
        img = DynamicImage::ImageRgba8(img.view(x, y, w, h).to_image());
    }
    if img.width() > max_width {
        img = shrink(img, max_width)?;
    }
    if look.greyscale {
        img = DynamicImage::ImageLuma8(img.to_luma8());
    }
    let mut rgba = img.into_rgba8();
    if look.contrast.abs() > 0.01 {
        imageops::colorops::contrast_in_place(&mut rgba, look.contrast * 60.0);
    }
    if look.invert {
        imageops::invert(&mut rgba);
    }
    Ok(rgba)
}

/// Scales a page or a cover down to `width` pixels wide, keeping its shape.
pub(crate) fn shrink(img: DynamicImage, width: u32) -> anyhow::Result<DynamicImage> {
    // Grey, colour, or colour with alpha, 8 bits each: what pages are, and what's resized.
    let img = match img {
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_) => {
            img
        }
        other if other.color().has_alpha() => DynamicImage::ImageRgba8(other.into_rgba8()),
        other => DynamicImage::ImageRgb8(other.into_rgb8()),
    };
    let width = width.max(1);
    let height = (img.height() as f64 * width as f64 / img.width() as f64).round() as u32;
    let height = height.max(1);
    let pixels = img
        .pixel_type()
        .context("a page's pixels can't be scaled")?;
    let mut scaled = Image::new(width, height, pixels);
    let bilinear = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    Resizer::new().resize(&img, &mut scaled, &bilinear)?;
    let scaled = scaled.into_vec();
    match img {
        DynamicImage::ImageLuma8(_) => {
            GrayImage::from_raw(width, height, scaled).map(DynamicImage::ImageLuma8)
        }
        DynamicImage::ImageRgb8(_) => {
            RgbImage::from_raw(width, height, scaled).map(DynamicImage::ImageRgb8)
        }
        _ => RgbaImage::from_raw(width, height, scaled).map(DynamicImage::ImageRgba8),
    }
    .context("a scaled page came out the wrong size")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    /// A `w`×`h` page of `margin` with a dark block at (x, y, bw, bh).
    fn page(w: u32, h: u32, margin: u8, block: (u32, u32, u32, u32)) -> DynamicImage {
        let mut img = RgbaImage::from_pixel(w, h, Rgba([margin, margin, margin, 255]));
        let (x, y, bw, bh) = block;
        for py in y..y + bh {
            for px in x..x + bw {
                img.put_pixel(px, py, Rgba([90, 60, 120, 255]));
            }
        }
        DynamicImage::ImageRgba8(img)
    }

    #[test]
    fn white_margins_are_found() {
        let img = page(200, 300, 250, (20, 30, 150, 240));
        assert_eq!(content_box(&img), Some((18, 28, 154, 244)));
    }

    #[test]
    fn black_margins_are_found_too() {
        let img = page(200, 300, 5, (40, 10, 120, 280));
        assert_eq!(content_box(&img), Some((38, 8, 124, 284)));
    }

    #[test]
    fn artwork_to_the_edge_and_tiny_content_are_left_alone() {
        let grey = page(200, 300, 128, (20, 30, 150, 240));
        assert_eq!(content_box(&grey), None, "grey edges aren't margins");
        let speck = page(200, 300, 250, (95, 145, 10, 10));
        assert_eq!(content_box(&speck), None, "cropping would take most of it");
        let full = page(200, 300, 250, (0, 0, 200, 300));
        assert_eq!(content_box(&full), None, "nothing to crop");
    }

    #[test]
    fn rendering_crops_scales_and_recolours() {
        let img = page(400, 600, 250, (40, 60, 320, 480));
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let plain = render(&bytes, 1000, Look::default()).unwrap();
        assert_eq!(plain.dimensions(), (400, 600));
        let cropped = render(
            &bytes,
            1000,
            Look {
                crop: true,
                ..Look::default()
            },
        )
        .unwrap();
        assert_eq!(cropped.dimensions(), (324, 484));
        let small = render(
            &bytes,
            200,
            Look {
                crop: true,
                ..Look::default()
            },
        )
        .unwrap();
        assert_eq!(small.dimensions(), (200, 299), "324×484 at 200 wide");
        let inverted = render(
            &bytes,
            1000,
            Look {
                invert: true,
                ..Look::default()
            },
        )
        .unwrap();
        assert_eq!(inverted.get_pixel(0, 0)[0], 5);
        let grey = render(
            &bytes,
            1000,
            Look {
                greyscale: true,
                ..Look::default()
            },
        )
        .unwrap();
        let p = grey.get_pixel(200, 300);
        assert!(p[0] == p[1] && p[1] == p[2]);
    }

    #[test]
    fn shrinking_keeps_the_shape_and_the_picture_in_grey_colour_and_alpha() {
        let page = page(400, 600, 250, (100, 150, 200, 300));
        let kinds = [
            DynamicImage::ImageLuma8(page.to_luma8()),
            DynamicImage::ImageRgb8(page.to_rgb8()),
            page.clone(),
            DynamicImage::ImageRgb16(page.to_rgb16()),
        ];
        for kind in kinds {
            let small = shrink(kind, 100).unwrap().into_rgba8();
            assert_eq!(small.dimensions(), (100, 150));
            assert_eq!(small.get_pixel(5, 5).0, [250, 250, 250, 255], "margin");
            let inside = small.get_pixel(50, 75).0;
            assert!(inside[0] < 100 && inside[3] == 255, "the block: {inside:?}");
        }
    }
}
