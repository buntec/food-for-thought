//! Turns a file from an untrusted server into an icon that is safe to keep.
use image::{ImageFormat, ImageReader, Limits, RgbaImage, imageops};
use quick_xml::{
    NsReader,
    events::Event,
    name::{Namespace, ResolveResult},
};
use std::io::Cursor;

/// Icons are shown at 16 pixels, which is 48 on a phone's screen.
pub(super) const SHARP: u32 = 48;
const STORED: u32 = 64;
const MIN_SIDE: u32 = 8;
const MAX_SIDE: u32 = 2048;
const MAX_ALLOC: u64 = 32 * 1024 * 1024;
const MAX_SVG: usize = 128 * 1024;

#[derive(Debug, PartialEq)]
pub(super) struct Icon {
    pub mime: &'static str,
    pub data: Vec<u8>,
    /// The longer side of the original, or the maximum if it scales.
    pub size: u32,
}

/// The declared type plays no role, only what the file contains.
pub(super) fn check(bytes: &[u8]) -> Option<Icon> {
    match image::guess_format(bytes) {
        Ok(ImageFormat::Ico) => raster(&best_in_ico(bytes)?, ImageFormat::Ico),
        Ok(format) => raster(bytes, format),
        Err(_) => svg(bytes),
    }
}

// Store a small PNG of our own making: no animation, metadata or trailing data.
fn raster(bytes: &[u8], format: ImageFormat) -> Option<Icon> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut image = reader.decode().ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    let size = width.max(height);
    // A banner would be too thin to recognize, and tiny images are trackers.
    if width.min(height) < MIN_SIDE || size > 2 * width.min(height) {
        return None;
    }
    if image.pixels().all(|pixel| pixel.0[3] < 16) {
        return None;
    }
    if size > STORED {
        let side = |n: u32| (n * STORED / size).max(1);
        image = shrink(image, side(width), side(height));
    }
    let mut data = Cursor::new(Vec::new());
    image.write_to(&mut data, ImageFormat::Png).ok()?;
    Some(Icon {
        mime: "image/png",
        data: data.into_inner(),
        size,
    })
}

// Weigh colors by their opacity, or the invisible color of transparent pixels
// would show at the edges.
fn shrink(mut image: RgbaImage, width: u32, height: u32) -> RgbaImage {
    for pixel in image.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let scale = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
        pixel.0 = [scale(r), scale(g), scale(b), a];
    }
    let mut small = imageops::resize(&image, width, height, imageops::FilterType::Lanczos3);
    for pixel in small.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        if a > 0 {
            let scale = |c: u8| (u32::from(c) * 255 / u32::from(a)).min(255) as u8;
            pixel.0 = [scale(r), scale(g), scale(b), a];
        }
    }
    small
}

// The decoder picks by color depth first. Pass it a file with only the smallest
// sharp image, or the largest one if none is.
fn best_in_ico(bytes: &[u8]) -> Option<Vec<u8>> {
    let count = u16::from_le_bytes(bytes.get(4..6)?.try_into().ok()?);
    let entry = bytes
        .get(6..)?
        .as_chunks::<16>()
        .0
        .iter()
        .take(count.into())
        .max_by_key(|entry| {
            // Zero stands for 256.
            let side = u32::from(entry[0].wrapping_sub(1)) + 1;
            let depth = u16::from_le_bytes([entry[6], entry[7]]);
            let fit = if side >= SHARP { 1000 - side } else { side };
            (fit, depth)
        })?;
    let number = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
    let (length, start) = (number(8), number(12));
    let image = bytes.get(start..start.checked_add(length)?)?;
    let mut file = vec![0, 0, 1, 0, 1, 0];
    file.extend_from_slice(&entry[..12]);
    file.extend_from_slice(&22_u32.to_le_bytes());
    file.extend_from_slice(image);
    Some(file)
}

// Kept as it is, so that it stays sharp and can adapt to dark mode. What makes
// it harmless are the headers it is served with. Reject here what could still
// keep a browser busy: entities, and copies of copies of copies.
fn svg(bytes: &[u8]) -> Option<Icon> {
    if bytes.len() > MAX_SVG {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.trim_start_matches('\u{feff}').trim();
    let mut reader = NsReader::from_str(text);
    let (mut depth, mut elements, mut copies) = (0_usize, 0_usize, 0_usize);
    loop {
        let (namespace, event) = reader.read_resolved_event().ok()?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.local_name();
                if elements == 0 {
                    let svg = Namespace(b"http://www.w3.org/2000/svg");
                    if name.as_ref() != b"svg" || namespace != ResolveResult::Bound(svg) {
                        return None;
                    }
                } else if depth == 0 {
                    return None;
                }
                elements += 1;
                copies += usize::from(matches!(
                    name.as_ref(),
                    b"use" | b"pattern" | b"mask" | b"marker" | b"feImage"
                ));
                depth += usize::from(!is_empty);
                if depth > 64 || copies > 16 {
                    return None;
                }
            }
            Event::End(_) => depth -= 1,
            Event::DocType(text) if text.contains(&b'[') => return None,
            Event::Eof if depth == 0 && elements > 1 => break,
            Event::Eof => return None,
            _ => (),
        }
    }
    Some(Icon {
        mime: "image/svg+xml; charset=utf-8",
        data: text.into(),
        size: u32::MAX,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn encode(image: &RgbaImage, format: ImageFormat) -> Vec<u8> {
        let mut data = Cursor::new(Vec::new());
        let image = image::DynamicImage::from(image.clone());
        let image = match format {
            ImageFormat::Jpeg => image.into_rgb8().into(),
            _ => image,
        };
        image.write_to(&mut data, format).unwrap();
        data.into_inner()
    }

    fn square(side: u32) -> RgbaImage {
        RgbaImage::from_pixel(side, side, Rgba([200, 40, 10, 255]))
    }

    fn decoded(icon: &Icon) -> RgbaImage {
        assert_eq!(icon.mime, "image/png");
        image::load_from_memory_with_format(&icon.data, ImageFormat::Png)
            .unwrap()
            .into_rgba8()
    }

    #[test]
    fn raster_formats_become_small_pngs() {
        use ImageFormat::*;
        for format in [Png, Gif, Jpeg, WebP, Bmp, Ico] {
            let icon = check(&encode(&square(180), format)).unwrap();
            assert_eq!(icon.size, 180, "{format:?}");
            assert_eq!(decoded(&icon).dimensions(), (64, 64));
            // Nothing is scaled up.
            let icon = check(&encode(&square(16), format)).unwrap();
            assert_eq!(decoded(&icon).dimensions(), (16, 16));
        }
    }

    #[test]
    fn unusable_images() {
        let png = |image: RgbaImage| encode(&image, ImageFormat::Png);
        for bytes in [
            vec![],
            b"<!doctype html><title>Not found</title>".to_vec(),
            png(square(1)),
            png(RgbaImage::from_pixel(64, 20, Rgba([1, 2, 3, 255]))),
            png(RgbaImage::new(64, 64)),
            png(square(MAX_SIDE + 1)),
            png(square(64))[..60].to_vec(),
            // Directories that point outside of the file.
            [&[0, 0, 1, 0, 1, 0][..], &[255; 16]].concat(),
            [0, 0, 1, 0, 9, 0].to_vec(),
        ] {
            assert_eq!(check(&bytes), None);
        }
    }

    #[test]
    fn declared_dimensions_are_rejected_before_allocating() {
        let mut png = encode(&square(64), ImageFormat::Png);
        png[16..24].copy_from_slice(&[0x7f, 0xff, 0xff, 0xff, 0x7f, 0xff, 0xff, 0xff]);
        assert_eq!(check(&png), None);
    }

    #[test]
    fn ico_uses_the_smallest_sharp_image() {
        let images: Vec<_> = [16, 128, 48, 32]
            .map(|side| encode(&square(side), ImageFormat::Png))
            .into();
        let mut file = vec![0, 0, 1, 0, 4, 0];
        let mut start = 6 + 4 * 16;
        for (image, side) in images.iter().zip([16, 128, 48, 32]) {
            // The smallest claims the highest color depth.
            file.extend_from_slice(&[side, side, 0, 0, 1, 0, if side == 16 { 32 } else { 8 }, 0]);
            file.extend_from_slice(&(image.len() as u32).to_le_bytes());
            file.extend_from_slice(&(start as u32).to_le_bytes());
            start += image.len();
        }
        file.extend(images.concat());
        assert_eq!(check(&file).unwrap().size, 48);
    }

    #[test]
    fn shrinking_ignores_the_color_of_transparent_pixels() {
        let image = RgbaImage::from_fn(256, 256, |x, _| {
            Rgba(if x < 130 {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 0]
            })
        });
        let icon = check(&encode(&image, ImageFormat::Png)).unwrap();
        for pixel in decoded(&icon).pixels().filter(|p| p.0[3] > 8) {
            assert!(pixel.0[0] > 225, "{pixel:?}");
        }
    }

    #[test]
    fn svg_documents() {
        let wrap = |body: &str| format!("<svg xmlns='http://www.w3.org/2000/svg'>{body}</svg>");
        let path = "<path d='M0 0h9v9z'/>";
        for good in [
            wrap(path),
            format!("\u{feff}<?xml version='1.0'?><!-- x -->{}", wrap(path)),
            format!("<s:svg xmlns:s='http://www.w3.org/2000/svg'>{path}</s:svg>"),
            format!(
                "<!DOCTYPE svg PUBLIC '-//W3C//DTD SVG 1.1//EN' 'http://x/svg11.dtd'>{}",
                wrap(path)
            ),
        ] {
            let icon = check(good.as_bytes()).expect(&good);
            assert!(icon.mime.starts_with("image/svg+xml"));
            assert!(icon.size > SHARP);
        }
        for bad in [
            wrap(""),
            wrap("<g>"),
            format!("<svg>{path}</svg>"),
            format!("<html xmlns='http://www.w3.org/1999/xhtml'>{path}</html>"),
            wrap(path) + &wrap(path),
            format!("<!DOCTYPE svg [<!ENTITY a 'aaaa'>]>{}", wrap(path)),
            wrap(&"<use href='#a'/>".repeat(17)),
            wrap(&("<g>".repeat(64) + &"</g>".repeat(64))),
            wrap(&format!("<!--{}-->{path}", "x".repeat(MAX_SVG))),
        ] {
            assert_eq!(check(bad.as_bytes()), None, "{}", &bad[..bad.len().min(99)]);
        }
    }
}
