use super::*;

/// The picture given to the window is the code itself: square, one
/// pixel a module; no text or too long a text gives an empty picture.
#[test]
fn the_picture_for_the_window_is_the_code_or_nothing() {
    let shown = qr_picture("grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq7zyv4m").size();
    let side = crate::qr::grid("grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq7zyv4m").map(|g| g.side()).and_then(|s| u32::try_from(s).ok());
    assert_eq!(Some(shown.width), side);
    assert_eq!(shown.width, shown.height);
    assert!(shown.width > 28);
    assert_eq!(qr_picture("").size().width, 0);
    assert_eq!(qr_picture(&"a".repeat(crate::qr::MAX_BYTES.saturating_add(1))).size().width, 0);
}
