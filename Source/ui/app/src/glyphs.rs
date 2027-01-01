//! Icons as pictures. Some graphics drivers lose the small outlines Skia sends
//! them, while pictures arrive: draw the outline here, on the processor.
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{cell::RefCell, collections::HashMap};
use zeno::{Cap, Mask, Stroke, Transform};

const MAX_SIDE: u32 = 1024;
const MAX_KEPT: usize = 512;
// Cells are as wide as their buttons, and a window being resized asks for many.
const MAX_CELLS: usize = 96;
const MAX_CELL_BYTES: usize = 24 * 1024 * 1024;

type Key = (String, u32, u32, u32);

thread_local! {
    // Every row of a list shows the same few icons.
    static KEPT: RefCell<HashMap<Key, Image>> = RefCell::default();
    static CELLS: RefCell<HashMap<[u32; 4], Image>> = RefCell::default();
    static GRAIN: Image = Image::from_rgba8(draw_grain());
}

pub(crate) fn wire(glyphs: &crate::ui::Glyphs) {
    glyphs.on_picture(|outline, view, side, line| picture(&outline, view, side, line));
    glyphs.on_hexagon(hexagon);
    glyphs.on_glow(glow);
    glyphs.on_grain(|| GRAIN.with(Image::clone));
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

/// The light around a cell this wide (`spread` above 0: the picture is larger by
/// it on every side) or inside its edge (below 0).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // bounded below
fn glow(width: f32, spread: f32) -> Image {
    let side = MAX_SIDE as f32;
    if !(width >= 1. && width <= side && spread.abs() >= 1. && spread.abs() <= width) { return Image::default(); }
    let key = [width.to_bits(), spread.to_bits(), u32::MAX, u32::MAX];
    CELLS.with_borrow_mut(|kept| {
        if let Some(image) = kept.get(&key) { return image.clone(); }
        if kept.len() >= MAX_CELLS { kept.clear(); }
        let image = Image::from_rgba8(draw_glow(width, spread));
        kept.insert(key, image.clone());
        image
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a part of a byte, sides bounded by `glow`
fn draw_glow(width: f32, spread: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let around = spread.max(0.) * 2.;
    let (wide, high) = ((width + around).round() as u32, (width * TALL + around).round() as u32);
    let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(wide, high);
    for (y, row) in picture.make_mut_slice().chunks_mut(wide as usize).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let far = from_edge(x as f32 + 0.5 - wide as f32 / 2., y as f32 + 0.5 - high as f32 / 2., width);
            // nothing on the other side of the edge
            let part = if spread > 0. { if far < 0. { 0. } else { 1. - far / spread } } else if far > 0. { 0. } else { 1. - far / spread };
            let part = part.clamp(0., 1.);
            *pixel = Rgba8Pixel { r: 255, g: 255, b: 255, a: (part * part * 255.) as u8 };
        }
    }
    picture
}

/// Side of the tile of grain; the eye does not find where it repeats.
const GRAIN_SIDE: u32 = 160;

/// Light and dark points, the same at every start.
fn draw_grain() -> SharedPixelBuffer<Rgba8Pixel> {
    let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(GRAIN_SIDE, GRAIN_SIDE);
    let mut state = 0x9E37_79B9_u32;
    for pixel in picture.make_mut_slice() {
        // xorshift: looks random, needs nothing from the system
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let [point, ..] = state.to_be_bytes();
        let tone = if point > 127 { 255 } else { 0 };
        *pixel = Rgba8Pixel { r: tone, g: tone, b: tone, a: point.abs_diff(127).saturating_mul(2) };
    }
    picture
}

/// Height of a cell for a width of 1.
const TALL: f32 = 1.154_700_5;

/// How far a point, counted from the middle, lies outside a cell this wide with
/// rounded corners; below 0 inside.
fn from_edge(x: f32, y: f32, width: f32) -> f32 {
    let soft = width * 0.13;
    let reach = width / 2. - soft;
    // a cell lying on its flat side: the axes change places
    let (mut along, mut up) = (y.abs(), x.abs());
    let fold = (0.866_025_4f32.mul_add(-along, 0.5 * up)).min(0.) * 2.;
    along -= fold * -0.866_025_4;
    up -= fold * 0.5;
    let half = 0.577_350_3 * reach;
    (along - along.clamp(-half, half)).hypot(up - reach).copysign(up - reach) - soft
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // bounded below
/// `fade` above 0 keeps the top and lets the rest go, below 0 the bottom: light and
/// shade on a cell. The window paints a picture in one colour only.
fn hexagon(width: f32, height: f32, line: f32, fade: f32) -> Image {
    if !(width >= 1. && height >= 1. && line >= 0. && line < width && fade.is_finite()) {
        return Image::default();
    }
    let (wide, high) = ((width.round() as u32).min(MAX_SIDE), (height.round() as u32).min(MAX_SIDE));
    let key = [wide, high, line.to_bits(), fade.to_bits()];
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
        let image = Image::from_rgba8(faded(draw_cell(wide, high, line), fade));
        kept.insert(key, image.clone());
        image
    })
}

/// The picture with its alpha going down to nothing past the middle.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a part of a byte
fn faded(mut picture: SharedPixelBuffer<Rgba8Pixel>, fade: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    if fade == 0. { return picture; }
    let (wide, last) = (picture.width() as usize, picture.height().saturating_sub(1).max(1) as f32);
    for (y, row) in picture.make_mut_slice().chunks_mut(wide.max(1)).enumerate() {
        let far = y as f32 / last;
        let keep = (1. - if fade > 0. { far } else { 1. - far } / 0.6).clamp(0., 1.);
        for pixel in row { pixel.a = (f32::from(pixel.a) * keep) as u8; }
    }
    picture
}

/// Six corners, a point above and below, each a little rounded; the same shape the
/// light around it has. A line lies wholly inside.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a part of a byte
fn draw_cell(wide: u32, high: u32, line: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(wide, high);
    let width = wide as f32;
    for (y, row) in picture.make_mut_slice().chunks_mut(wide.max(1) as usize).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let far = from_edge(x as f32 + 0.5 - width / 2., y as f32 + 0.5 - high as f32 / 2., width);
            let covered = if line > 0. { (far + line / 2.).abs() - line / 2. } else { far };
            *pixel = Rgba8Pixel { r: 255, g: 255, b: 255, a: ((0.5 - covered).clamp(0., 1.) * 255.) as u8 };
        }
    }
    picture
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
    fn a_cell_has_a_point_above_and_below_and_a_line_inside() {
        let at = |b: &SharedPixelBuffer<Rgba8Pixel>, x: usize, y: usize| b.as_slice()[y * b.width() as usize + x].a;
        for (wide, high) in [(108u32, 125u32), (216, 250), (60, 69)] {
            let (right, bottom, middle) = (wide as usize - 1, high as usize - 1, wide as usize / 2);
            let half = high as usize / 2;
            let full = draw_cell(wide, high, 0.);
            for (x, y) in [(0, 0), (right, 0), (0, bottom), (right, bottom), (2, high as usize / 10)] { assert_eq!(at(&full, x, y), 0, "{wide} {x} {y}"); }
            for (x, y) in [(middle, high as usize / 12), (middle, bottom - high as usize / 12), (1, half), (right - 1, half), (middle, half)] { assert!(at(&full, x, y) > 200, "{wide} {x} {y}"); }
            let edge = draw_cell(wide, high, 2.);
            assert!(at(&edge, 1, half) > 80 && at(&edge, right - 1, half) > 80);
            assert_eq!(at(&edge, middle, half), 0);
        }
        for (w, h, line) in [(0., 44., 0.), (44., 0., 0.), (f32::NAN, 44., 1.), (90., 44., f32::NAN), (44., 90., 44.)] {
            assert_eq!(hexagon(w, h, line, 0.).size().width, 0);
        }
        assert_eq!(hexagon(108., 125., 0., f32::NAN).size().width, 0);
        let (lit, shaded) = (faded(draw_cell(108, 125, 0.), 1.), faded(draw_cell(108, 125, 0.), -1.));
        assert!(at(&lit, 54, 12) > 150 && at(&lit, 54, 40) > 60 && at(&lit, 54, 80) == 0);
        assert!(at(&shaded, 54, 112) > 150 && at(&shaded, 54, 85) > 60 && at(&shaded, 54, 45) == 0);
    }

    #[test]
    fn a_glow_follows_the_edge_on_its_own_side_only() {
        // the middle of a flat side, a point, the middle
        assert!(from_edge(50., 0., 100.).abs() < 0.1 && from_edge(-50., 0., 100.).abs() < 0.1);
        assert!(from_edge(0., 0., 100.) < -45. && from_edge(70., 0., 100.) > 19.);
        assert!(from_edge(0., 57.7, 100.) > 0. && from_edge(0., 50., 100.) < 0., "a rounded point");
        let at = |b: &SharedPixelBuffer<Rgba8Pixel>, x: u32, y: u32| b.as_slice()[(y * b.width() + x) as usize].a;
        let outer = draw_glow(100., 12.);
        assert_eq!((outer.width(), outer.height()), (124, 139));
        assert!(at(&outer, 11, 69) > 200 && at(&outer, 5, 69) > 20 && at(&outer, 0, 0) == 0 && at(&outer, 62, 69) == 0);
        let inner = draw_glow(100., -12.);
        assert!(at(&inner, 1, 57) > 180 && at(&inner, 8, 57) < 60 && at(&inner, 50, 57) == 0);
        for (width, spread) in [(0., 5.), (100., 0.), (f32::NAN, 5.), (100., f32::NAN), (1e9, 5.), (10., 50.)] { assert_eq!(glow(width, spread).size().width, 0); }
    }

    #[test]
    fn the_grain_has_as_much_light_as_dark_and_no_rows() {
        let grain = draw_grain();
        let light = |part: &[Rgba8Pixel]| part.iter().filter(|p| p.r == 255).count();
        let all = light(grain.as_slice());
        assert!((11_800..13_800).contains(&all), "{all}");
        for row in grain.as_slice().chunks(GRAIN_SIDE as usize) { assert!((45..115).contains(&light(row)), "{}", light(row)); }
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
