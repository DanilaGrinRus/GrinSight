//! 0.5.9: the text of a QR code in a picture the owner chose.
//!
//! The picture may come from anyone. Its size is limited before it is
//! unpacked, the reader runs apart from the window, and a failure inside it
//! is "no code was read", never a failure of the wallet. The text is only
//! returned: what it is and what may be done with it is decided elsewhere.

use image::{imageops, GrayImage, ImageFormat, ImageReader, Limits, Luma};
use std::cell::Cell;
use std::io::{Cursor, Read};
use std::path::Path;

/// More than a photograph of a phone takes.
const FILE_LIMIT: u64 = 32 << 20;
const SIDE_LIMIT: u32 = 12_000;
const MEMORY_LIMIT: u64 = 256 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// The file did not open.
    File,
    /// Not a PNG or JPEG, or a damaged one.
    Picture,
    /// Larger than is looked at.
    Large,
    /// No code was read.
    NoCode,
    /// Codes of different texts: the owner has to say which.
    Several,
}

thread_local! {
    static READING: Cell<bool> = const { Cell::new(false) };
}

/// True while the reader of codes works on this thread: a panic there is
/// caught and is not a failure of the window.
pub(crate) fn reading() -> bool {
    READING.get()
}

pub(crate) fn file(path: &Path) -> Result<String, Why> {
    let file = std::fs::File::open(path).map_err(|_| Why::File)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(Why::File);
    }
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT.saturating_add(1)).read_to_end(&mut bytes).map_err(|_| Why::File)?;
    if u64::try_from(bytes.len()).map_or(true, |n| n > FILE_LIMIT) {
        return Err(Why::Large);
    }
    picture(&bytes)
}

fn picture(bytes: &[u8]) -> Result<String, Why> {
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|_| Why::Picture);
    let mut decoder = reader()?;
    if !matches!(decoder.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return Err(Why::Picture);
    }
    let (width, height) = reader()?.into_dimensions().map_err(|_| Why::Picture)?;
    if width > SIDE_LIMIT || height > SIDE_LIMIT {
        return Err(Why::Large);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(SIDE_LIMIT);
    limits.max_image_height = Some(SIDE_LIMIT);
    limits.max_alloc = Some(MEMORY_LIMIT);
    decoder.limits(limits);
    let full = decoder.decode().map_err(|why| match why {
        image::ImageError::Limits(_) => Why::Large,
        _ => Why::Picture,
    })?;
    let grey = if full.color().has_alpha() {
        // what is clear is seen on white, as a page shows it
        let mut grey = full.to_luma_alpha8();
        GrayImage::from_fn(grey.width(), grey.height(), |x, y| {
            let [shade, cover] = grey.get_pixel_mut(x, y).0;
            let (shade, cover) = (u32::from(shade), u32::from(cover));
            let light = shade.saturating_mul(cover).saturating_add(255u32.saturating_mul(255u32.saturating_sub(cover)));
            Luma([u8::try_from(light / 255).unwrap_or(255)])
        })
    } else {
        full.into_luma8()
    };
    codes(&grey)
}

/// The picture is tried at a few sizes: a large photograph is read better
/// smaller, and a code of a few pixels a module only larger. The shades are
/// parted by their surroundings (a photograph) and by one line for the whole
/// picture (a small or blurred screenshot). Then light on dark.
fn codes(grey: &GrayImage) -> Result<String, Why> {
    let longest = grey.width().max(grey.height());
    let mut sizes = Vec::new();
    for size in [1600u32, 3200, 900] {
        if longest > size {
            let scaled = |side: u32| u64::from(side).saturating_mul(u64::from(size)).checked_div(u64::from(longest)).and_then(|n| u32::try_from(n).ok()).unwrap_or(1).max(1);
            sizes.push(imageops::thumbnail(grey, scaled(grey.width()), scaled(grey.height())));
        }
    }
    if longest <= 3200 {
        sizes.insert(0, grey.clone());
    }
    if longest <= 600 {
        sizes.push(imageops::resize(grey, grey.width().saturating_mul(3), grey.height().saturating_mul(3), imageops::FilterType::Triangle));
        sizes.push(imageops::resize(grey, grey.width().saturating_mul(5), grey.height().saturating_mul(5), imageops::FilterType::CatmullRom));
    }
    for light_on_dark in [false, true] {
        for size in &sizes {
            let mut found = attempt(size, light_on_dark, None);
            if found.is_empty() {
                found = attempt(size, light_on_dark, Some(middle(size)));
            }
            found.sort_unstable();
            found.dedup();
            if found.len() > 1 {
                return Err(Why::Several);
            }
            if let Some(text) = found.pop() {
                return Ok(text);
            }
        }
    }
    Err(Why::NoCode)
}

/// The shade that parts the dark of the picture from the light best (Otsu).
fn middle(grey: &GrayImage) -> u8 {
    let mut counts = [0f64; 256];
    for shade in grey.as_raw() {
        if let Some(count) = counts.get_mut(usize::from(*shade)) { *count += 1.; }
    }
    let sum = |from: &[f64]| from.iter().sum::<f64>();
    let weighted: Vec<f64> = (0u8..=255).zip(counts).map(|(shade, count)| f64::from(shade) * count).collect();
    let (all, whole) = (sum(&counts), sum(&weighted));
    let (mut dark, mut dark_sum, mut best) = (0f64, 0f64, (0f64, 128u8));
    for ((shade, count), part) in (0u8..=255).zip(counts).zip(&weighted) {
        dark += count;
        dark_sum += part;
        let light = all - dark;
        if dark == 0. || light == 0. { continue; }
        let apart = dark_sum / dark - (whole - dark_sum) / light;
        let spread = dark * light * apart * apart;
        if spread > best.0 { best = (spread, shade); }
    }
    best.1
}

fn attempt(grey: &GrayImage, light_on_dark: bool, line: Option<u8>) -> Vec<String> {
    let (Ok(width), Ok(height)) = (usize::try_from(grey.width()), usize::try_from(grey.height())) else { return Vec::new() };
    guarded(|| {
        let shade = |x: usize, y: usize| grey.as_raw().get(y.saturating_mul(width).saturating_add(x)).copied().unwrap_or(255);
        let mut prepared = match line {
            Some(line) => rqrr::PreparedImage::prepare_from_bitmap(width, height, |x, y| (shade(x, y) <= line) != light_on_dark),
            None => rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| {
                if light_on_dark { 255u8.saturating_sub(shade(x, y)) } else { shade(x, y) }
            }),
        };
        prepared.detect_grids().iter().filter_map(|grid| grid.decode().ok()).map(|(_, text)| text).filter(|text| !text.is_empty()).collect()
    }).unwrap_or_default()
}

fn guarded<T>(work: impl FnOnce() -> T) -> Option<T> {
    READING.set(true);
    let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok();
    READING.set(false);
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    type Test = Result<(), Box<dyn std::error::Error>>;
    const ADDRESS: &str = "grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq7zyv4m";

    fn long(prefix: &str, len: usize) -> String {
        const SIGNS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz123456789";
        let mut at = 7usize;
        prefix.chars().chain(std::iter::from_fn(|| {
            at = at.wrapping_mul(1_103_515_245).wrapping_add(12_345) % 2_147_483_648;
            SIGNS.get((at >> 12) % SIGNS.len()).copied().map(char::from)
        })).take(len).collect()
    }

    fn drawn(text: &str, zoom: usize) -> Result<GrayImage, Box<dyn std::error::Error>> {
        let png = crate::qr::grid(text).and_then(|g| g.png(zoom)).ok_or("code")?;
        Ok(image::load_from_memory(&png)?.into_luma8())
    }

    /// Turned about its middle on a larger light sheet.
    fn turned(from: &GrayImage, degrees: f64) -> GrayImage {
        let side = from.width().saturating_mul(3) / 2;
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (half, middle) = (f64::from(side) / 2., f64::from(from.width()) / 2.);
        GrayImage::from_fn(side, side, |x, y| {
            let (dx, dy) = (f64::from(x) + 0.5 - half, f64::from(y) + 0.5 - half);
            let (u, v) = (dx * cos + dy * sin + middle, dy * cos - dx * sin + middle);
            if u < 0. || v < 0. { return Luma([235]); }
            from.get_pixel_checked(u as u32, v as u32).copied().unwrap_or(Luma([235]))
        })
    }

    fn jpeg(from: &GrayImage, quality: u8) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(from)?;
        Ok(out)
    }

    #[test]
    fn every_code_of_the_wallet_is_read_back_from_its_picture() -> Test {
        let mut failed = Vec::new();
        for text in [ADDRESS.to_string(), long("grinsight:contact?v=2&d=", 480), long("BEGINSLATEPACK. ", 1100), "Счёт · 1,5".into()] {
            for zoom in [1usize, 2, 3, 4, 8] {
                let png = crate::qr::grid(&text).and_then(|g| g.png(zoom)).ok_or("code")?;
                let read = picture(&png);
                if read.as_deref() != Ok(text.as_str()) { failed.push((text.len(), zoom, read)); }
            }
        }
        assert!(failed.is_empty(), "length, pixels a module: {failed:?}");
        Ok(())
    }

    /// Every size of code, so that a size the reader is weak at is seen.
    #[test]
    fn codes_of_every_size_are_read() -> Test {
        let mut failed = Vec::new();
        for len in (20..=crate::qr::MAX_BYTES).step_by(97) {
            let text = long("BEGINSLATEPACK. ", len);
            if codes(&drawn(&text, 4)?).as_deref() != Ok(text.as_str()) {
                failed.push((len, crate::qr::grid(&text).map(|g| g.side().saturating_sub(8))));
            }
        }
        assert!(failed.is_empty(), "length and modules: {failed:?}");
        Ok(())
    }

    #[test]
    fn a_turned_shrunk_pressed_or_inverted_code_is_read() -> Test {
        let mut failed = Vec::new();
        for text in [ADDRESS.to_string(), long("grinsight:contact?v=2&d=", 480)] {
            let clean = drawn(&text, 8)?;
            let mut see = |name: String, read: Result<String, Why>| {
                if read.as_deref() != Ok(text.as_str()) { failed.push((text.len(), name, read)); }
            };
            for degrees in [3., 17., 45., 90., 200.] {
                see(format!("turned {degrees}"), codes(&turned(&clean, degrees)));
            }
            for eighths in [3, 4, 5, 6, 7] {
                let small = imageops::resize(&clean, clean.width() * eighths / 8, clean.height() * eighths / 8, imageops::FilterType::Triangle);
                see(format!("shrunk {eighths}/8"), codes(&small));
                see(format!("shrunk {eighths}/8 and pressed"), picture(&jpeg(&small, 60)?));
            }
            see("turned and pressed".into(), picture(&jpeg(&turned(&clean, 5.), 55)?));
            let mut inverted = clean.clone();
            imageops::invert(&mut inverted);
            see("inverted".into(), codes(&inverted));
            // a photograph: the code is a small part of a large picture
            let mut photo = GrayImage::from_pixel(4000, 3000, Luma([190]));
            imageops::replace(&mut photo, &clean, 1700, 900);
            see("in a photograph".into(), codes(&photo));
        }
        assert!(failed.is_empty(), "{failed:#?}");
        Ok(())
    }

    #[test]
    fn what_is_no_code_is_refused_by_its_reason() -> Test {
        let dir = tempfile::tempdir()?;
        assert_eq!(file(&dir.path().join("none.png")), Err(Why::File));
        assert_eq!(file(dir.path()), Err(Why::File));
        assert_eq!(picture(b""), Err(Why::Picture));
        assert_eq!(picture(b"GIF89a not one"), Err(Why::Picture));
        let png = crate::qr::grid(ADDRESS).and_then(|g| g.png(4)).ok_or("code")?;
        assert_eq!(picture(png.get(..png.len() / 2).ok_or("half")?), Err(Why::Picture));
        // a header that promises a picture of 60000 by 60000 is not unpacked
        let mut huge = png.clone();
        for at in [16usize, 20] {
            huge.get_mut(at..at + 4).ok_or("header")?.copy_from_slice(&60_000u32.to_be_bytes());
        }
        assert!(matches!(picture(&huge), Err(Why::Large | Why::Picture)));
        assert_eq!(codes(&GrayImage::from_pixel(700, 500, Luma([255]))), Err(Why::NoCode));
        let mut seed = 5u32;
        let noise = GrayImage::from_fn(500, 500, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Luma([u8::try_from(seed >> 24).unwrap_or(0)])
        });
        assert_eq!(codes(&noise), Err(Why::NoCode));
        // two different codes: neither is chosen for the owner; the same twice is one
        let (one, two) = (drawn(ADDRESS, 6)?, drawn("BEGINSLATEPACK. a. ENDSLATEPACK.", 6)?);
        let mut both = GrayImage::from_pixel(one.width() * 2 + 60, one.height(), Luma([255]));
        imageops::replace(&mut both, &one, 0, 0);
        imageops::replace(&mut both, &two, i64::from(one.width()) + 60, 0);
        assert_eq!(codes(&both), Err(Why::Several));
        imageops::replace(&mut both, &one, i64::from(one.width()) + 60, 0);
        assert_eq!(codes(&both).as_deref(), Ok(ADDRESS));
        Ok(())
    }

    #[test]
    fn a_failure_inside_the_reader_is_kept_apart() {
        assert_eq!(guarded(|| -> u8 { assert!(reading()); std::panic::resume_unwind(Box::new("synthetic")) }), None);
        assert!(!reading());
        assert_eq!(guarded(|| 5), Some(5));
    }
}
