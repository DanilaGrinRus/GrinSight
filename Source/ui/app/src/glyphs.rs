//! Icons as pictures. Some graphics drivers lose the small outlines Skia sends
//! them, while pictures arrive: draw the outline here, on the processor.
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{cell::RefCell, collections::HashMap, fmt::Write as _};
use zeno::{Cap, Fill, Mask, Stroke, Style, Transform};

const MAX_SIDE: u32 = 1024;
const MAX_KEPT: usize = 512;
// Cells are as wide as their buttons, and a window being resized asks for many.
const MAX_CELLS: usize = 96;
const MAX_WIDTH: u32 = 4096;
const MAX_CELL_BYTES: usize = 24 * 1024 * 1024;

type Key = (String, u32, u32, u32);

thread_local! {
    // Every row of a list shows the same few icons.
    static KEPT: RefCell<HashMap<Key, Image>> = RefCell::default();
    static CELLS: RefCell<HashMap<([u32; 4], bool), Image>> = RefCell::default();
}

pub(crate) fn wire(glyphs: &crate::ui::Glyphs) {
    glyphs.on_picture(|outline, view, side, line| picture(&outline, view, side, line));
    glyphs.on_cell(|width, height, tip, line| cell(width, height, tip, line, false));
    glyphs.on_cell_side(|width, height, tip, up| cell(width, height, tip, up, true));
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

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // bounded below
fn cell(width: f32, height: f32, tip: f32, line: f32, side: bool) -> Image {
    if !(width >= 1. && height >= 1. && tip >= 0. && line >= 0. && line < height) {
        return Image::default();
    }
    let (wide, high) = ((width.round() as u32).min(MAX_WIDTH), (height.round() as u32).min(MAX_SIDE));
    let key = ([wide, high, tip.to_bits(), line.to_bits()], side);
    CELLS.with_borrow_mut(|kept| {
        if let Some(image) = kept.get(&key) {
            return image.clone();
        }
        let bytes = |image: &Image| {
            let size = image.size();
            (size.width as usize).saturating_mul(size.height as usize).saturating_mul(4)
        };
        if kept.len() >= MAX_CELLS || kept.values().map(bytes).fold(0, usize::saturating_add) >= MAX_CELL_BYTES {
            kept.clear();
        }
        let image = Image::from_rgba8(if side { draw_side(wide, high, tip, line) } else { draw_cell(wide, high, tip, line) });
        kept.insert(key, image.clone());
        image
    })
}

/// How far from a corner its rounding begins, at most.
const SOFT: f32 = 5.;
/// How much of the line is left at the lower edge: the light falls from above.
const LIT: f32 = 0.45;

/// Six corners, a point at each side, each a little rounded. A line lies wholly
/// inside the shape and fades downwards.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a share of a byte
fn draw_cell(wide: u32, high: u32, tip: f32, line: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let (w, h) = (wide as f32, high as f32);
    let (tip, d) = (tip.min(w / 2.), line / 2.);
    // how far the slanted sides move along the width when the shape shrinks by d
    let side = d * (tip * tip + h * h / 4.).sqrt() * 2. / h;
    let corner = tip * (1. - 2. * d / h) + side;
    let points = [(corner, d), (w - corner, d), (w - side, h / 2.), (w - corner, h - d), (corner, h - d), (side, h / 2.)];
    let toward = |(x, y): (f32, f32), (to_x, to_y): (f32, f32)| {
        let long = (to_x - x).hypot(to_y - y).max(f32::EPSILON);
        let part = SOFT.min(h * 0.1).min(long / 2.) / long;
        (x + (to_x - x) * part, y + (to_y - y) * part)
    };
    let mut path = String::new();
    let around = points.iter().cycle().skip(5).zip(points.iter()).zip(points.iter().cycle().skip(1));
    for (n, ((before, at), after)) in around.enumerate() {
        let ((x, y), (to_x, to_y)) = (toward(*at, *before), toward(*at, *after));
        let _ = write!(path, "{} {x} {y} Q {} {} {to_x} {to_y} ", if n == 0 { 'M' } else { 'L' }, at.0, at.1);
    }
    path.push('Z');
    let style: Style = if line > 0. { Stroke::new(line).into() } else { Fill::NonZero.into() };
    let (mut alpha, _) = Mask::new(path.as_str()).style(style).size(wide, high).render();
    if line > 0. {
        for (row, y) in alpha.chunks_mut(wide as usize).zip(0u16..) {
            let left = 1. - (1. - LIT) * f32::from(y) / h;
            for a in row { *a = (f32::from(*a) * left) as u8; }
        }
    }
    white(wide, high, alpha)
}

/// The cell drawn downwards by `up` pixels, without what the face covers.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // bounded below
fn draw_side(wide: u32, high: u32, tip: f32, up: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let up = (up.round() as u32).min(high.saturating_sub(1));
    let face = draw_cell(wide, high.saturating_sub(up), tip, 0.);
    let covered = |x: u32, y: u32| face.as_slice().get(y.saturating_mul(wide).saturating_add(x) as usize).map_or(0, |pixel| pixel.a);
    let alpha = (0..high).flat_map(|y| (0..wide).map(move |x| (x, y)))
        .map(|(x, y)| (y.saturating_sub(up)..y).map(|above| covered(x, above)).max().unwrap_or(0).saturating_sub(covered(x, y)))
        .collect();
    white(wide, high, alpha)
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
    white(pixels, pixels, alpha)
}

fn white(wide: u32, high: u32, alpha: Vec<u8>) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(wide, high);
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
    fn a_cell_has_a_point_at_each_side_and_a_line_inside() {
        let at = |b: &SharedPixelBuffer<Rgba8Pixel>, x: usize, y: usize| b.as_slice()[y * b.width() as usize + x].a;
        for (wide, high) in [(200u32, 44u32), (44, 44), (460, 55)] {
            let (right, bottom, middle) = (wide as usize - 1, high as usize - 1, high as usize / 2);
            let full = draw_cell(wide, high, high as f32 * 0.2887, 0.);
            for (x, y) in [(0, 0), (right, 0), (0, bottom), (right, bottom)] { assert_eq!(at(&full, x, y), 0); }
            for (x, y) in [(2, middle), (right - 2, middle), (wide as usize / 2, 0), (wide as usize / 2, bottom)] { assert!(at(&full, x, y) > 200, "{wide} {x} {y}"); }
            let edge = draw_cell(wide, high, high as f32 * 0.2887, 2.);
            // the line is brightest above and still seen below
            let (above, below) = (at(&edge, wide as usize / 2, 0), at(&edge, wide as usize / 2, bottom));
            assert!(above > 200 && (90..160).contains(&below), "{above} {below}");
            assert_eq!(at(&edge, wide as usize / 2, middle), 0);
            assert!(at(&edge, 2, middle) > 80 && at(&edge, right - 2, middle) > 80);
        }
        for (w, h, tip, line) in [(0., 44., 12., 0.), (44., 0., 12., 0.), (f32::NAN, 44., 12., 1.), (90., 44., f32::NAN, 1.), (90., 44., 12., 44.)] {
            assert_eq!(cell(w, h, tip, line, false).size().width, 0);
            assert_eq!(cell(w, h, tip, line, true).size().width, 0);
        }
        // the side is seen under the face only
        let side = draw_side(200, 44, 12., 3.);
        assert_eq!((side.width(), side.height()), (200, 44));
        for y in 0..41 { assert_eq!(at(&side, 100, y), 0, "{y}"); }
        for y in 41..44 { assert!(at(&side, 100, y) > 200, "{y}"); }
        for x in [0, 199] { assert_eq!(at(&side, x, 0), 0); }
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
