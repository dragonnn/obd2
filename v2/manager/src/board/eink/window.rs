use embedded_graphics::primitives::Rectangle;

use super::{DisplayRotation, HEIGHT, WIDTH};

/// Map a clipped drawing rectangle to the native (x, y, width, height) used by panel RAM.
pub(super) fn native(area: Rectangle, rotation: DisplayRotation) -> (u32, u32, u32, u32) {
    let (x, y) = (area.top_left.x as u32, area.top_left.y as u32);
    let (w, h) = (area.size.width, area.size.height);
    match rotation {
        DisplayRotation::Rotate0 => (x, y, w, h),
        DisplayRotation::Rotate90 => (WIDTH - y - h, x, h, w),
        DisplayRotation::Rotate180 => (WIDTH - x - w, HEIGHT - y - h, w, h),
        DisplayRotation::Rotate270 => (y, HEIGHT - x - w, h, w),
    }
}
