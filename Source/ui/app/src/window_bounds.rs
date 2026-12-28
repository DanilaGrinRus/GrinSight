//! Slint measures scroll overflow against the whole client, including any
//! part below the taskbar. Fit the initial window once, before user resizing.
use slint::{LogicalSize, PhysicalPosition, PhysicalSize};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};

#[allow(unsafe_code)]
fn work_area(at: PhysicalPosition) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).ok()?,
        ..Default::default()
    };
    // SAFETY: the point is passed by value, the sized output stays live
    // for the synchronous read. A disconnected monitor can fail the query.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: at.x, y: at.y }, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).as_bool().then_some(info.rcWork)
    }
}

fn fit_axis(start: i32, end: i32, origin: i32, size: u32, frame: u32) -> (i32, u32) {
    let span = end.saturating_sub(start);
    let available = u32::try_from(span).unwrap_or_default().saturating_sub(frame);
    if available == 0 || size == 0 {
        return (origin, size);
    }
    let fitted = size.min(available);
    let slack = i32::try_from(available.saturating_sub(fitted)).unwrap_or_default();
    (origin.clamp(start, start.saturating_add(slack)), fitted)
}

pub(crate) fn fit_on_open(window: &slint::Window) {
    fit(window, window.size());
}

/// Gives the window this size, as far as the screen has room for it, and says the size it got.
/// The size is told: right after a change the window itself still names the one before.
pub(crate) fn fit(window: &slint::Window, size: PhysicalSize) -> PhysicalSize {
    if window.is_maximized() || window.is_fullscreen() {
        return size;
    }
    let pos = window.position();
    // The invisible resize border can start on a neighbouring monitor.
    let inside = PhysicalPosition::new(pos.x.saturating_add(24), pos.y.saturating_add(24));
    let Some(area) = work_area(inside) else {
        if size != window.size() { window.set_size(size); }
        return size;
    };
    // Position is the outer origin, size is the client area. Reserve space
    // for the title and resizable borders in logical units at the current DPI.
    let frame = LogicalSize::new(24., 56.).to_physical(window.scale_factor());
    let (x, w) = fit_axis(area.left, area.right, pos.x, size.width, frame.width);
    let (y, h) = fit_axis(area.top, area.bottom, pos.y, size.height, frame.height);
    let fitted = PhysicalSize::new(w, h);
    if fitted != window.size() {
        window.set_size(fitted);
    }
    if (x, y) != (pos.x, pos.y) {
        window.set_position(PhysicalPosition::new(x, y));
    }
    fitted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_window_respects_work_area_and_scaled_borders() {
        assert_eq!(fit_axis(0, 728, 35, 960, 56), (0, 672));
        assert_eq!(fit_axis(0, 1020, 60, 1440, 84), (0, 936));
        assert_eq!(fit_axis(-1920, 0, -1300, 1280, 24), (-1304, 1280));
        assert_eq!(fit_axis(0, 1040, 12, 960, 56), (12, 960));
        assert_eq!(fit_axis(0, 0, 24, 960, 56), (24, 960));
    }
}
