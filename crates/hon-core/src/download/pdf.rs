use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, anyhow, bail};
use image::{GrayImage, ImageFormat, ImageReader, RgbImage};
use lopdf::{Dictionary, Document, Object, Stream, dictionary};

/// PDF readers reject pages longer than this many points (200 inches).
const MAX_PAGE_SIDE: f32 = 14400.0;

/// One page per image, page size = image pixel size in points, scaled down to fit
/// `MAX_PAGE_SIDE` (tall webtoon pages). JPEGs are embedded as-is; other formats are
/// stored losslessly as Flate-compressed RGB.
pub fn write_pdf(pages: &[Vec<u8>], dest: &Path) -> anyhow::Result<()> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::with_capacity(pages.len());
    for (i, bytes) in pages.iter().enumerate() {
        let (image, width, height) =
            image_xobject(bytes).with_context(|| format!("page {}", i + 1))?;
        let image_id = doc.add_object(image);
        let scale = (MAX_PAGE_SIDE / width.max(height) as f32).min(1.0);
        let (width, height) = (
            (width as f32 * scale).min(MAX_PAGE_SIDE),
            (height as f32 * scale).min(MAX_PAGE_SIDE),
        );
        let content = format!("q {width} 0 0 {height} 0 0 cm /Im0 Do Q");
        let content_id = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image_id } },
            "Contents" => content_id,
        });
        kids.push(Object::Reference(page_id));
    }
    let count = kids.len() as i64;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    doc.save(dest)?;
    Ok(())
}

fn image_xobject(bytes: &[u8]) -> anyhow::Result<(Stream, u32, u32)> {
    let format = image::guess_format(bytes).context("not a recognised image")?;
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), format).into_dimensions()?;
    let mut dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => width,
        "Height" => height,
        "BitsPerComponent" => 8,
    };
    if format == ImageFormat::Jpeg {
        match jpeg_components(bytes) {
            Some(1) => dict.set("ColorSpace", "DeviceGray"),
            Some(3) => dict.set("ColorSpace", "DeviceRGB"),
            Some(4) => {
                dict.set("ColorSpace", "DeviceCMYK");
                dict.set(
                    "Decode",
                    [1, 0, 1, 0, 1, 0, 1, 0].map(Object::from).to_vec(),
                );
            }
            Some(n) => bail!("unsupported JPEG with {n} colour components"),
            None => bail!("JPEG without a frame header"),
        }
        dict.set("Filter", "DCTDecode");
        let stream = Stream::new(dict, bytes.to_vec()).with_compression(false);
        return Ok((stream, width, height));
    }
    let rgb = image::load_from_memory_with_format(bytes, format)?.into_rgb8();
    dict.set("ColorSpace", "DeviceRGB");
    let mut stream = Stream::new(dict, rgb.into_raw());
    stream.compress()?;
    Ok((stream, width, height))
}

/// The pages of an image PDF, such as one hon wrote: each page's image, JPEGs exactly as
/// they went in and others (8-bit RGB or gray pixels) encoded as PNG. Pages without an image
/// (a text-only credits page) are left out.
pub fn read_pdf(path: &Path) -> anyhow::Result<Vec<Vec<u8>>> {
    let doc = Document::load(path)?;
    let mut pages = Vec::new();
    for (number, page_id) in doc.get_pages() {
        if let Some(image) = page_image(&doc, page_id).with_context(|| format!("page {number}"))? {
            pages.push(image);
        }
    }
    Ok(pages)
}

/// The page's largest image, looked up in its own resources and those it inherits.
fn page_image(doc: &Document, page_id: lopdf::ObjectId) -> anyhow::Result<Option<Vec<u8>>> {
    // A page's own resources replace the ones it would inherit.
    let page = doc.get_dictionary(page_id)?;
    let resources: Vec<&Dictionary> = match page.get_deref(b"Resources", doc) {
        Ok(own) => vec![own.as_dict()?],
        Err(_) => {
            let (_, inherited) = doc.get_page_resources(page_id)?;
            inherited
                .iter()
                .filter_map(|&id| doc.get_dictionary(id).ok())
                .collect()
        }
    };
    let mut best: Option<&lopdf::Stream> = None;
    for res in resources {
        let Ok(xobjects) = res.get_deref(b"XObject", doc).and_then(Object::as_dict) else {
            continue;
        };
        for (_, obj) in xobjects {
            let Ok(stream) = doc.dereference(obj).and_then(|(_, o)| o.as_stream()) else {
                continue;
            };
            if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Image") {
                continue;
            }
            let area = |s: &lopdf::Stream| {
                let dim = |k: &[u8]| s.dict.get(k).and_then(Object::as_i64).unwrap_or(0);
                dim(b"Width").saturating_mul(dim(b"Height"))
            };
            if best.is_none_or(|b| area(stream) > area(b)) {
                best = Some(stream);
            }
        }
    }
    let Some(stream) = best else {
        return Ok(None);
    };
    image_bytes(stream).map(Some)
}

fn image_bytes(stream: &lopdf::Stream) -> anyhow::Result<Vec<u8>> {
    let filter = stream.dict.get(b"Filter").and_then(Object::as_name).ok();
    match filter {
        Some(b"DCTDecode") => return Ok(stream.content.clone()),
        None | Some(b"FlateDecode") => {}
        Some(other) => bail!("{} images aren't supported", String::from_utf8_lossy(other)),
    }
    let bits = stream
        .dict
        .get(b"BitsPerComponent")
        .and_then(Object::as_i64);
    if bits.is_ok_and(|b| b != 8) {
        bail!("only 8-bit images are supported");
    }
    let size =
        |key: &[u8]| -> anyhow::Result<u32> { Ok(u32::try_from(stream.dict.get(key)?.as_i64()?)?) };
    let (width, height) = (size(b"Width")?, size(b"Height")?);
    let pixels = stream.decompressed_content()?;
    let grey = stream
        .dict
        .get(b"ColorSpace")
        .and_then(Object::as_name)
        .ok()
        == Some(b"DeviceGray".as_slice());
    let mut png = Cursor::new(Vec::new());
    if grey {
        GrayImage::from_raw(width, height, pixels)
            .ok_or_else(|| anyhow!("image data doesn't match its size"))?
            .write_to(&mut png, ImageFormat::Png)?;
    } else {
        RgbImage::from_raw(width, height, pixels)
            .ok_or_else(|| anyhow!("image data doesn't match its size"))?
            .write_to(&mut png, ImageFormat::Png)?;
    }
    Ok(png.into_inner())
}

/// Component count from the JPEG's start-of-frame header.
fn jpeg_components(bytes: &[u8]) -> Option<u8> {
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            return bytes.get(i + 9).copied();
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        i += 2 + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use lopdf::{Document, Object, Stream};

    use super::*;
    use crate::download::test_images;

    fn page_image(doc: &Document, page_no: u32) -> &Stream {
        let page_id = doc.get_pages()[&page_no];
        let page = doc.get_dictionary(page_id).unwrap();
        let resources = page
            .get_deref(b"Resources", doc)
            .unwrap()
            .as_dict()
            .unwrap();
        let xobjects = resources
            .get_deref(b"XObject", doc)
            .unwrap()
            .as_dict()
            .unwrap();
        let (_, image) = xobjects.iter().next().unwrap();
        doc.dereference(image).unwrap().1.as_stream().unwrap()
    }

    fn name<'a>(stream: &'a Stream, key: &[u8]) -> &'a [u8] {
        stream.dict.get(key).and_then(Object::as_name).unwrap()
    }

    #[test]
    fn pdf_embeds_jpeg_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("c.pdf");
        let pages = vec![
            test_images::jpeg_rgb(),
            test_images::jpeg_gray(),
            test_images::png(),
        ];
        write_pdf(&pages, &dest).unwrap();

        let doc = Document::load(&dest).unwrap();
        assert_eq!(doc.get_pages().len(), 3);

        let first = page_image(&doc, 1);
        assert_eq!(first.content, pages[0]);
        assert_eq!(name(first, b"Filter"), b"DCTDecode");
        assert_eq!(name(first, b"ColorSpace"), b"DeviceRGB");

        let second = page_image(&doc, 2);
        assert_eq!(second.content, pages[1]);
        assert_eq!(name(second, b"ColorSpace"), b"DeviceGray");

        let third = page_image(&doc, 3);
        assert_eq!(name(third, b"Filter"), b"FlateDecode");
        assert_eq!(third.dict.get(b"Width").unwrap().as_i64().unwrap(), 50);
        let rgb = image::load_from_memory(&pages[2]).unwrap().into_rgb8();
        assert_eq!(third.decompressed_content().unwrap(), rgb.into_raw());

        let first_page = doc.get_dictionary(doc.get_pages()[&1]).unwrap();
        assert_eq!(
            numbers(first_page.get(b"MediaBox").unwrap()),
            [0.0, 0.0, 40.0, 60.0]
        );
    }

    fn numbers(obj: &Object) -> Vec<f32> {
        obj.as_array()
            .unwrap()
            .iter()
            .map(|o| o.as_float().unwrap())
            .collect()
    }

    #[test]
    fn reads_inherited_images_and_skips_text_pages() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("c.pdf");
        write_pdf(&[test_images::jpeg_rgb()], &dest).unwrap();

        // Move the page's resources up to the page tree, as many other tools write them,
        // and add a page with no image.
        let mut doc = Document::load(&dest).unwrap();
        let page_id = doc.get_pages()[&1];
        let page = doc.get_dictionary_mut(page_id).unwrap();
        let resources = page.remove(b"Resources").unwrap();
        let pages_id = page.get(b"Parent").unwrap().as_reference().unwrap();
        let resources_id = doc.add_object(resources);
        let blank_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Resources" => Dictionary::new(),
        });
        let pages = doc.get_dictionary_mut(pages_id).unwrap();
        pages.set("Resources", resources_id);
        pages.set("Kids", vec![page_id.into(), blank_id.into()]);
        pages.set("Count", 2);
        doc.save(&dest).unwrap();

        assert_eq!(read_pdf(&dest).unwrap(), [test_images::jpeg_rgb()]);
    }

    #[test]
    fn tall_page_scaled_into_pdf_size_limit() {
        let tall = image::GrayImage::from_pixel(800, 20000, image::Luma([200]));
        let mut jpeg = std::io::Cursor::new(Vec::new());
        tall.write_to(&mut jpeg, ImageFormat::Jpeg).unwrap();
        let jpeg = jpeg.into_inner();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("c.pdf");
        write_pdf(&[jpeg.clone(), test_images::jpeg_rgb()], &dest).unwrap();

        let doc = Document::load(&dest).unwrap();
        let pages = doc.get_pages();
        let first = doc.get_dictionary(pages[&1]).unwrap();
        assert_eq!(
            numbers(first.get(b"MediaBox").unwrap()),
            [0.0, 0.0, 576.0, 14400.0]
        );
        let content = doc.get_page_content(pages[&1]);
        assert_eq!(
            String::from_utf8(content).unwrap().trim_end(),
            "q 576 0 0 14400 0 0 cm /Im0 Do Q"
        );
        assert_eq!(page_image(&doc, 1).content, jpeg, "not re-encoded");

        let second = doc.get_dictionary(pages[&2]).unwrap();
        assert_eq!(
            numbers(second.get(b"MediaBox").unwrap()),
            [0.0, 0.0, 40.0, 60.0],
            "small pages keep their size"
        );
    }
}
