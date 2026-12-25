//! Drawing primitives shared by the panel and its views.
use core::convert::Infallible;

use embedded_graphics::{
    draw_target::Translated,
    mono_font::{MonoFont, MonoTextStyle},
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{Line, PrimitiveStyle, Rectangle},
    text::{Alignment, Baseline, Text, TextStyleBuilder},
};

use crate::board::eink::{Eink, PartialUpdateError};

pub trait Canvas: DrawTarget<Color = BinaryColor, Error = Infallible> {
    async fn flush_region(&mut self, area: Rectangle) -> Result<(), PartialUpdateError>;
}

impl Canvas for Eink {
    async fn flush_region(&mut self, area: Rectangle) -> Result<(), PartialUpdateError> {
        Eink::flush_region(self, area).await
    }
}

// A child draws into its parent's framebuffer. The parent flushes the combined area.
impl<T: DrawTarget<Color = BinaryColor, Error = Infallible>> Canvas for Translated<'_, T> {
    async fn flush_region(&mut self, _area: Rectangle) -> Result<(), PartialUpdateError> {
        Ok(())
    }
}

pub(super) const CONTENT_SIZE: Size = Size::new(250, 81);

pub(super) fn line(target: &mut impl Canvas, from: Point, to: Point, width: u32, color: BinaryColor) {
    Line::new(from, to).into_styled(PrimitiveStyle::with_stroke(color, width)).draw(target).unwrap();
}

pub(super) fn text(
    target: &mut impl Canvas,
    value: &str,
    position: Point,
    font: &MonoFont<'_>,
    alignment: Alignment,
    color: BinaryColor,
) {
    let style = TextStyleBuilder::new().alignment(alignment).baseline(Baseline::Middle).build();
    Text::with_text_style(value, position, MonoTextStyle::new(font, color), style).draw(target).unwrap();
}
