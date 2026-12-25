//! Icons as pictures. Some graphics drivers lose the small outlines Skia sends
//! them, while pictures arrive: draw the outline here, on the processor.
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{cell::RefCell, collections::HashMap};
use zeno::{Cap, Mask, Stroke, Transform};

const MAX_SIDE: u32 = 1024;
const MAX_KEPT: usize = 512;

type Key = (String, u32, u32, u32);

thread_local! {
    // Every row of a list shows the same few icons.
    static KEPT: RefCell<HashMap<Key, Image>> = RefCell::default();
}

pub(crate) fn wire(glyphs: &crate::ui::Glyphs) {
    glyphs.on_picture(|outline, view, side, line| picture(&outline, view, side, line));
    glyphs.set_ready(true);
}

fn picture(outline: &str, view: f32, side: f32, line: f32) -> Image {
    if outline.is_empty() || !(view > 0. && side > 0. && line > 0.) {
        return Image::default();
    }
    let key = (outline.to_owned(), view.to_bits(), side.to_bits(), line.to_bits());
    KEPT.with_borrow_mut(|kept| {
        if let Some(image) = kept.get(&key) {
            return image.clone();
        }
        if kept.len() >= MAX_KEPT {
            kept.clear();
        }
        let image = Image::from_rgba8(draw(outline, view, side, line));
        kept.insert(key, image.clone());
        image
    })
}

/// White, with the line in the alpha channel. The window adds the colour.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // bounded below
fn draw(outline: &str, view: f32, side: f32, line: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let pixels = (side.round() as u32).clamp(1, MAX_SIDE);
    let scale = pixels as f32 / view;
    let mut stroke = Stroke::new(line);
    // The width is in pixels already, whatever the size of the view box.
    stroke.cap(Cap::Round).scale(false);
    let (alpha, _) = Mask::new(outline)
        .style(stroke)
        .transform(Some(Transform::scale(scale, scale)))
        .size(pixels, pixels)
        .render();
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(pixels, pixels);
    for (pixel, a) in buffer.make_mut_slice().iter_mut().zip(alpha) {
        *pixel = Rgba8Pixel { r: 255, g: 255, b: 255, a };
    }
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(outline: &str, side: f32, line: f32) -> Vec<Vec<u8>> {
        let b = draw(outline, 24., side, line);
        b.as_slice().chunks(b.width() as usize).map(|r| r.iter().map(|p| p.a).collect()).collect()
    }

    #[test]
    fn a_line_keeps_its_place_and_its_width_in_pixels() {
        // Twice the view box: the middle is at 24, the line is 4 pixels wide.
        let rows = alpha("M 4 12 L 20 12", 48., 4.);
        assert_eq!(rows.len(), 48);
        for (y, row) in rows.iter().enumerate() {
            let inside = (22..26).contains(&y);
            assert_eq!(row[24] > 200, inside, "row {y}");
            assert_eq!(row[2], 0);
            assert_eq!(row[45], 0);
        }
    }

    #[test]
    fn every_icon_of_the_window_can_be_drawn() {
        let source = include_str!("../ui/parts.slint");
        let mut found = 0;
        for text in source.split('"') {
            let start = text.strip_prefix('M').map(str::trim_start).unwrap_or("");
            if !start.starts_with(|c: char| c.is_ascii_digit()) {
                continue;
            }
            found += 1;
            let covered: u32 = alpha(text, 16., 2.).iter().flatten().map(|a| u32::from(*a)).sum();
            assert!(covered > 255 * 4, "{text}");
        }
        assert!(found > 30, "{found}");
    }

    #[test]
    fn odd_values_give_an_empty_picture() {
        for (view, side, line) in [(0., 16., 2.), (24., 0., 2.), (24., 16., 0.), (f32::NAN, 16., 2.)] {
            assert_eq!(picture("M 1 1 L 9 9", view, side, line).size().width, 0);
        }
        assert_eq!(picture("", 24., 16., 2.).size().width, 0);
        assert_eq!(picture("M 1 1 L 9 9", 24., 1e9, 2.).size().width, MAX_SIDE);
    }
}
