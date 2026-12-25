//! E-ink widgets own their drawing and partial refreshes.

use embedded_graphics::pixelcolor::BinaryColor;

use crate::board::eink::PartialUpdateError;

mod car;
mod charge;
mod drawing;
mod panel;
mod text;

pub use car::Car;
pub use charge::Charge;
pub use drawing::Canvas;
pub use panel::Panel;
pub use text::Text;

pub const BACKGROUND: BinaryColor = BinaryColor::On;
const FOREGROUND: BinaryColor = BinaryColor::Off;

pub trait Widget {
    /// Draw changed pixels and refresh the target. Returns false if nothing was drawn.
    async fn draw(&mut self, eink: &mut impl Canvas) -> Result<bool, PartialUpdateError>;
}
