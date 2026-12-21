//! Local artwork only. An untrusted listing supplies a short name, never a file or URL.
use slint::{Color, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString};
use std::sync::LazyLock;

const SIDE: usize = 20;
struct Icon {
    name: String,
    mask: [u8; SIDE * SIDE],
}

static ICONS: LazyLock<Vec<Icon>> = LazyLock::new(|| {
    let data: serde_json::Value = serde_json::from_str(
        include_str!("../../../../../paycore/board-pipe/board-icons.json"),
    ).unwrap_or_default();
    let icons = data.get("icons").and_then(serde_json::Value::as_array);
    icons.into_iter().flatten().filter_map(|item| {
        let name = item.get("name")?.as_str()?.to_owned();
        let rows = item.get("rows")?.as_array()?;
        if rows.len() != SIDE { return None; }
        let mut mask = [0; SIDE * SIDE];
        for (line, row) in mask.as_chunks_mut::<SIDE>().0.iter_mut().zip(rows) {
            let row = row.as_str()?;
            if row.len() != SIDE { return None; }
            for (pixel, symbol) in line.iter_mut().zip(row.bytes()) {
                *pixel = match symbol {
                    b'#' => 255,
                    b'.' => 0,
                    _ => return None,
                };
            }
        }
        Some(Icon { name, mask })
    }).collect()
});

pub(super) fn names() -> ModelRc<SharedString> {
    crate::model(ICONS.iter().map(|icon| icon.name.as_str().into()).collect())
}

pub(super) fn render(name: SharedString, tint: Color) -> Image {
    let name = fly_paycore_board_pipe::board_icon(&name);
    let Some(icon) = ICONS.iter().find(|icon| icon.name == name) else {
        return Image::default();
    };
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(20, 20);
    for (pixel, &alpha) in pixels.make_mut_bytes().as_chunks_mut::<4>().0.iter_mut().zip(&icon.mask) {
        pixel.copy_from_slice(&[tint.red(), tint.green(), tint.blue(), alpha]);
    }
    Image::from_rgba8(pixels)
}

#[test]
fn palette_has_a_translated_label_and_pixels_for_each_wire_name() {
    let ui = include_str!("../../../ui/marketplace.slint");
    assert_eq!(ICONS.len(), 40);
    let mut names = std::collections::BTreeSet::new();
    for icon in ICONS.iter() {
        assert!(names.insert(&icon.name));
        assert_eq!(fly_paycore_board_pipe::board_icon(&icon.name), icon.name);
        assert!(icon.mask.contains(&255) && icon.mask.contains(&0));
        assert!(ui.contains(&format!(r#"name == "{}""#, icon.name)));
    }
    assert_eq!(fly_paycore_board_pipe::board_icon("unknown"), "other");
}
