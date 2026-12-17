use super::*;
use crate::checked::{Checked, TestResult};
use image::{ImageEncoder, Rgb, RgbImage, RgbaImage};

#[test]
fn orientation_is_baked_in_without_exif_or_private_bytes() -> TestResult {
    let pixels = RgbImage::from_pixel(32, 64, Rgb([11, 77, 155]));
    // Little endian TIFF, a single SHORT Orientation=6 (90° clockwise).
    let exif = b"II\x2a\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00PRIVATE_CAMERA_ID";
    let mut input = vec![];
    let mut encoder = JpegEncoder::new(&mut input);
    encoder.set_exif_metadata(exif.to_vec()).checked()?;
    encoder.encode_image(&pixels).checked()?;
    let jpeg = encode(&input).checked()?;
    let out = preview(&jpeg).checked()?;
    assert_eq!((out.width(), out.height()), (64, 32));
    assert!(!jpeg.windows(4).any(|w| w == b"Exif"));
    assert!(!jpeg.windows(7).any(|w| w == b"PRIVATE"));
    Ok(())
}

#[test]
fn invisible_pixels_are_flattened_before_export() -> TestResult {
    let src = RgbaImage::from_pixel(4, 3, Rgba([170, 20, 0, 0]));
    for format in [ImageFormat::Png, ImageFormat::WebP] {
        let mut input = Cursor::new(Vec::new());
        src.write_to(&mut input, format).checked()?;
        assert!(matches!(preview(input.get_ref()), Err(Error::Format)));
        let jpeg = encode(input.get_ref()).checked()?;
        let pixels = preview(&jpeg).checked()?;
        assert!(pixels.as_bytes().iter().all(|&v| v >= 250));
    }
    Ok(())
}

#[test]
fn network_preview_requires_decodable_jpeg_pixels() {
    // Markers alone do not make the bytes returned by a server a photo.
    let framed = b"\xff\xd8\xff\xe0\x00\x04AB\xff\xd9";
    assert_eq!(image::guess_format(framed).ok(), Some(ImageFormat::Jpeg));
    assert!(matches!(preview(framed), Err(Error::Format)));
    for bytes in [
        b"hello".as_slice(),
        b"<html>test</html>",
        b"<svg/>",
        b"GIF89a",
    ] {
        assert!(matches!(preview(bytes), Err(Error::Format)));
    }
}

#[test]
fn network_photo_size_limit_includes_the_boundary_in_both_orientations() -> TestResult {
    for (width, height) in [(MAX_SIDE, 1), (1, MAX_SIDE)] {
        let mut jpeg = Vec::new();
        JpegEncoder::new(&mut jpeg)
            .encode_image(&RgbImage::new(width, height))
            .checked()?;
        let pixels = preview(&jpeg).checked()?;
        assert_eq!((pixels.width(), pixels.height()), (width, height));
    }
    Ok(())
}

#[test]
fn high_detail_input_fits_both_network_limits() -> TestResult {
    let mut seed = 19u32;
    let mut sample = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        u8::try_from(seed >> 24).unwrap_or_default()
    };
    let source = RgbImage::from_fn(1500, 512, |_, _| Rgb([sample(), sample(), sample()]));
    let mut input = Vec::new();
    JpegEncoder::new_with_quality(&mut input, 92)
        .encode_image(&source)
        .checked()?;
    assert!(input.len() > MAX_JPEG);
    assert!(matches!(preview(&input), Err(Error::TooLarge)));
    let jpeg = encode(&input).checked()?;
    assert!(jpeg.len() <= MAX_JPEG);
    let pixels = preview(&jpeg).checked()?;
    assert!(pixels.width() <= MAX_SIDE && pixels.height() <= MAX_SIDE);
    Ok(())
}

#[test]
fn reject_non_photo_truncated_and_oversized_files() -> TestResult {
    assert!(matches!(encode(b"not an image"), Err(Error::Format)));
    assert!(matches!(preview(b"\xff\xd8\xff\xea"), Err(Error::Format)));
    let oversized = RgbImage::new(MAX_SIDE.saturating_add(1), 1);
    let mut input = Vec::new();
    JpegEncoder::new(&mut input)
        .encode_image(&oversized)
        .checked()?;
    assert!(matches!(preview(&input), Err(Error::TooLarge)));
    let dir = tempfile::tempdir().checked()?;
    assert!(matches!(prepare(dir.path()), Err(Error::Read)));
    let path = dir.path().join("not-an-image.jpg");
    let file = std::fs::File::create(&path).checked()?;
    file.set_len(MAX_ORIGINAL.saturating_add(1)).checked()?;
    drop(file);
    assert!(matches!(prepare(&path), Err(Error::TooLarge)));
    Ok(())
}
