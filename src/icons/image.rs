//! Turns a file from an untrusted server into an icon that is safe to keep.
use image::{ImageFormat, ImageReader, Limits, RgbaImage, imageops};
use quick_xml::{
    NsReader,
    events::{BytesStart, Event},
    name::{Namespace, ResolveResult},
};
use std::{collections::HashSet, io::Cursor};

/// Icons are shown at 16 pixels, which is 48 on a phone's screen.
pub(super) const SHARP: u32 = 48;
const STORED: u32 = 64;
const MIN_SIDE: u32 = 8;
const MAX_SIDE: u32 = 2048;
const MAX_ALLOC: u64 = 32 * 1024 * 1024;
/// For all files, however they arrive.
pub(super) const MAX_BYTES: usize = 1024 * 1024;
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
    if bytes.len() > MAX_BYTES {
        return None;
    }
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

// Elements that draw nothing where they are, with all they contain.
const UNSEEN: [&[u8]; 14] = [
    b"defs",
    b"symbol",
    b"clipPath",
    b"mask",
    b"pattern",
    b"marker",
    b"filter",
    b"linearGradient",
    b"radialGradient",
    b"title",
    b"desc",
    b"metadata",
    b"script",
    b"style",
];

#[derive(Default)]
struct Attributes(Vec<(Vec<u8>, String)>);

impl Attributes {
    fn read(tag: &BytesStart<'_>) -> Option<Self> {
        let mut found = Vec::new();
        for attribute in tag.attributes() {
            let attribute = attribute.ok()?;
            let value = std::str::from_utf8(&attribute.value).ok()?.trim();
            found.push((attribute.key.local_name().as_ref().to_vec(), value.into()));
        }
        Some(Self(found))
    }

    fn get(&self, name: &str) -> &str {
        self.0
            .iter()
            .find(|(key, _)| key == name.as_bytes())
            .map_or("", |(_, value)| value)
    }

    fn is_hidden(&self) -> bool {
        let style: String = self.get("style").split_whitespace().collect();
        let mut styles = style.split(';');
        self.get("display") == "none"
            || self.get("opacity") == "0"
            || styles.any(|s| matches!(s, "display:none" | "opacity:0"))
    }

    /// Whether a shape or image with these attributes can show anything.
    fn draws(&self, name: &[u8]) -> bool {
        let zero = |name| self.get(name) == "0";
        match name {
            b"path" => !matches!(self.get("d"), "" | "none"),
            b"polygon" | b"polyline" => !self.get("points").is_empty(),
            b"rect" => !zero("width") && !zero("height"),
            b"circle" => !zero("r"),
            b"ellipse" => !zero("rx") && !zero("ry"),
            b"line" => true,
            // Others would have to be loaded.
            b"image" => self
                .get("href")
                .get(..11)
                .is_some_and(|start| start.eq_ignore_ascii_case("data:image/")),
            _ => false,
        }
    }
}

// Kept as it is, so that it stays sharp and can adapt to dark mode. What makes
// it harmless are the headers it is served with. Reject here what could still
// keep a browser busy: entities, and copies of copies of copies. Also reject
// documents without anything to see, as the browser would load them and show
// nothing. This reads the structure only. A renderer would need fonts for the
// many icons that are an emoji, and could not be stopped on a hostile file.
fn svg(bytes: &[u8]) -> Option<Icon> {
    if bytes.len() > MAX_SVG {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.trim_start_matches('\u{feff}').trim();
    let mut reader = NsReader::from_str(text);
    let (mut depth, mut elements, mut copies) = (0_usize, 0_usize, 0_usize);
    // The depths of the outermost unseen element and text element we are in.
    let (mut unseen, mut writing) = (None, None);
    let (mut is_visible, mut has_shapes) = (false, false);
    let (mut ids, mut used) = (HashSet::new(), Vec::new());
    loop {
        let (namespace, event) = reader.read_resolved_event().ok()?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.local_name();
                let name = name.as_ref();
                let is_svg =
                    namespace == ResolveResult::Bound(Namespace(b"http://www.w3.org/2000/svg"));
                if depth == 0 && (elements > 0 || name != b"svg" || !is_svg) {
                    return None;
                }
                elements += 1;
                copies += usize::from(matches!(
                    name,
                    b"use" | b"pattern" | b"mask" | b"marker" | b"feImage"
                ));
                if depth >= 64 || copies > 16 {
                    return None;
                }
                let attributes = Attributes::read(&tag)?;
                let skips = !is_svg || UNSEEN.contains(&name) || attributes.is_hidden();
                if unseen.is_none() && skips && !is_empty {
                    unseen = Some(depth);
                }
                let is_seen = unseen.is_none() && !skips;
                if is_svg && attributes.draws(name) {
                    has_shapes = true;
                    is_visible |= is_seen;
                }
                if is_seen && name == b"use" {
                    used.extend(attributes.get("href").strip_prefix('#').map(String::from));
                }
                if is_svg && name == b"text" && writing.is_none() && !is_empty {
                    writing = Some(depth);
                }
                ids.insert(attributes.get("id").to_owned());
                depth += usize::from(!is_empty);
            }
            Event::End(_) => {
                depth -= 1;
                unseen = unseen.filter(|&at| at < depth);
                writing = writing.filter(|&at| at < depth);
            }
            Event::Text(text) if writing.is_some() && !text.trim_ascii().is_empty() => {
                has_shapes = true;
                is_visible |= unseen.is_none();
            }
            Event::CData(_) | Event::GeneralRef(_) if writing.is_some() => {
                has_shapes = true;
                is_visible |= unseen.is_none();
            }
            Event::DocType(text) if text.contains(&b'[') => return None,
            Event::Eof if depth == 0 && elements > 0 => break,
            Event::Eof => return None,
            _ => (),
        }
    }
    let shows_copy = has_shapes && used.iter().any(|id| !id.is_empty() && ids.contains(id));
    (is_visible || shows_copy).then(|| Icon {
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
            "<s:svg xmlns:s='http://www.w3.org/2000/svg'><s:path d='M0 0h9'/></s:svg>".to_owned(),
            format!(
                "<!DOCTYPE svg PUBLIC '-//W3C//DTD SVG 1.1//EN' 'http://x/svg11.dtd'>{}",
                wrap(path)
            ),
            wrap("<text y='.9em'>&#x1F3AF;</text>"),
            wrap("<g><rect width='9' height='9'/></g>"),
            wrap(&format!("<symbol id='a'>{path}</symbol><use href='#a'/>")),
            wrap("<image href='data:image/png;base64,AAAA'/>"),
            wrap(&format!("<g display='none'>{path}</g>{path}")),
        ] {
            let icon = check(good.as_bytes()).expect(&good);
            assert!(icon.mime.starts_with("image/svg+xml"));
            assert!(icon.size > SHARP);
        }
        for bad in [
            wrap(""),
            wrap("<g>"),
            // Nothing to see.
            wrap("<title>Icon</title>"),
            wrap("<g/>"),
            wrap("<path/><path d=''/><circle r='0'/>"),
            wrap("<text> </text><title>x</title>"),
            wrap(&format!("<defs><g>{path}</g></defs>")),
            wrap(&format!("<g style='fill: red; display: none'>{path}</g>")),
            wrap(&format!("<defs>{path}</defs><use href='#missing'/>")),
            wrap("<g id='a'/><use href='#a'/>"),
            wrap("<image href='https://example.org/x.png'/>"),
            wrap("<path xmlns='urn:other' d='M0 0h9v9z'/>"),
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
