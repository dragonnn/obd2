//! E-ink widgets own their drawing and partial refreshes.

use embedded_graphics::pixelcolor::BinaryColor;

use crate::board::eink::{Eink, PartialUpdateError};

mod text;
pub use text::Text;

pub const BACKGROUND: BinaryColor = BinaryColor::On;
const FOREGROUND: BinaryColor = BinaryColor::Off;

pub trait Widget {
    /// Returns true if the widget refreshed the panel. Unchanged widgets leave it asleep.
    async fn draw(&mut self, eink: &mut Eink) -> Result<bool, PartialUpdateError>;
}
