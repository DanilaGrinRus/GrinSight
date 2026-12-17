use super::{Error, Pixels, Prepared};
use fly_paycore_board_pipe::MAX_PHOTO_BYTES as MAX_JPEG;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, Pixel, Rgba};
use std::io::{Cursor, Read};
use std::path::Path;
use zeroize::Zeroizing;

// File sizes and decoder allocations are separate limits. A tiny compressed
// file may describe many pixels. The network accepts only the smaller JPEG.
const MAX_ORIGINAL: u64 = 16 * 1024 * 1024;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_SIDE: u32 = 1440;

fn image_error(err: image::ImageError) -> Error {
    if matches!(err, image::ImageError::Limits(_)) {
        Error::TooLarge
    } else {
        Error::Format
    }
}

fn load(bytes: &[u8], original: bool) -> Result<DynamicImage, Error> {
    let format = image::guess_format(bytes).map_err(image_error)?;
    match format {
        ImageFormat::Jpeg if bytes.ends_with(&[0xff, 0xd9]) || original => (),
        ImageFormat::Png | ImageFormat::WebP if original => (),
        _ => return Err(Error::Format),
    }
    let side = if original { 8192 } else { MAX_SIDE };
    let allocation = if original { 64 << 20 } else { 8 << 20 };
    let mut limits = Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(allocation);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return Err(Error::Format);
    }
    if u64::from(w).saturating_mul(u64::from(h)) > MAX_PIXELS || decoder.total_bytes() > allocation
    {
        return Err(Error::TooLarge);
    }
    // Our own JPEGs already have their orientation applied. Do not use
    // metadata from the network to decide how to render them.
    if !original {
        return DynamicImage::from_decoder(decoder).map_err(image_error);
    }
    let orientation = decoder.orientation().map_err(image_error)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(image_error)?;
    // Never expose invisible RGB data from a transparent source image.
    // Flatten before scaling, otherwise transparent neighbours may bleed.
    if image.color().has_alpha() {
        let mut rgba = image.into_rgba8();
        for pixel in rgba.pixels_mut() {
            let mut opaque = Rgba([255, 255, 255, 255]);
            opaque.blend(pixel);
            *pixel = opaque;
        }
        image = DynamicImage::ImageRgba8(rgba);
    }
    if w.max(h) > MAX_SIDE {
        image = image.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    image.apply_orientation(orientation);
    Ok(image)
}

fn encode(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let source = load(bytes, true)?;
    // Recreate the image from pixels even for small JPEG originals. Do
    // not copy EXIF, GPS, embedded previews, comments, ICC or XMP data.
    let mut jpeg = Vec::new();
    for (side, quality) in [
        (MAX_SIDE, 84),
        (1120, 76),
        (864, 70),
        (640, 64),
        (448, 60),
        (256, 58),
    ] {
        let reduced;
        let current = if source.width().max(source.height()) > side {
            reduced = source.thumbnail(side, side);
            &reduced
        } else {
            &source
        };
        jpeg.clear();
        JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&current.to_rgb8())
            .map_err(image_error)?;
        if jpeg.len() <= MAX_JPEG {
            jpeg.shrink_to_fit();
            return Ok(jpeg);
        }
    }
    Err(Error::TooLarge)
}

pub(super) fn preview(bytes: &[u8]) -> Result<Pixels, Error> {
    if bytes.len() > MAX_JPEG {
        return Err(Error::TooLarge);
    }
    let rgb = load(bytes, false)?.into_rgb8();
    Ok(Pixels::clone_from_slice(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
    ))
}

pub(super) fn prepare(path: &Path) -> Prepared {
    if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(Error::Read);
    }
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        open.custom_flags(i32::try_from(flags.bits()).map_err(|_| Error::Read)?);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = open.open(path).map_err(|_| Error::Read)?;
    let meta = file.metadata().map_err(|_| Error::Read)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(Error::Read);
    }
    if meta.len() > MAX_ORIGINAL {
        return Err(Error::TooLarge);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    let n = file
        .take(MAX_ORIGINAL.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Read)?;
    if u64::try_from(n).ok() != Some(meta.len()) {
        return Err(Error::Read);
    }
    let jpeg = encode(&bytes)?;
    drop(bytes);
    // Show precisely what another GrinSight will decode, before upload.
    let pixels = preview(&jpeg)?;
    Ok(Some((jpeg, pixels)))
}

#[cfg(test)]
mod tests;
