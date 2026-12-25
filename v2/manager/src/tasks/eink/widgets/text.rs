use embedded_graphics::{
    mono_font::{MonoFont, MonoTextStyle},
    prelude::*,
    primitives::Rectangle,
    text::{Alignment, Baseline, Text as Label, TextStyle, TextStyleBuilder},
};
use heapless::{CapacityError, String};
use profont::PROFONT_9_POINT;

use super::{BACKGROUND, Canvas, FOREGROUND, Widget};
use crate::board::eink::PartialUpdateError;

/// A fixed anchor and a growing refresh area. N is the UTF-8 byte capacity.
pub struct Text<const N: usize = 64> {
    position: Point,
    font: &'static MonoFont<'static>,
    style: TextStyle,
    value: String<N>,
    area: Rectangle,
    dirty: bool,
}

impl<const N: usize> Text<N> {
    /// The default anchor is the top left of the first line.
    pub fn new(x: i32, y: i32) -> Self {
        Self {
            position: Point::new(x, y),
            font: &PROFONT_9_POINT,
            style: TextStyleBuilder::new().baseline(Baseline::Top).build(),
            value: String::new(),
            area: Rectangle::zero(),
            dirty: false,
        }
    }

    pub fn with_font(mut self, font: &'static MonoFont<'static>) -> Self {
        self.font = font;
        self.dirty = true;
        self
    }

    pub fn with_style(mut self, style: TextStyle) -> Self {
        self.style = style;
        self.dirty = true;
        self
    }

    /// Keep the selected edge or center at the widget's x coordinate as the text changes.
    pub fn with_alignment(self, alignment: Alignment) -> Self {
        let mut style = self.style;
        style.alignment = alignment;
        self.with_style(style)
    }

    pub fn set_text(&mut self, value: &str) -> Result<(), CapacityError> {
        if self.value.as_str() != value {
            self.value = String::try_from(value)?;
            self.dirty = true;
        }
        Ok(())
    }
}

impl<const N: usize> Widget for Text<N> {
    async fn draw(&mut self, eink: &mut impl Canvas) -> Result<bool, PartialUpdateError> {
        if !self.dirty {
            return Ok(false);
        }

        let font = MonoTextStyle::new(self.font, FOREGROUND);
        let label = Label::with_text_style(&self.value, self.position, font, self.style);
        let bounds = label.bounding_box().intersection(&eink.bounding_box());
        // Keep both edges of right-aligned or centered text, including after an empty value.
        if let Some(end) = bounds.bottom_right() {
            self.area = match self.area.bottom_right() {
                Some(old_end) => Rectangle::with_corners(
                    self.area.top_left.component_min(bounds.top_left),
                    old_end.component_max(end),
                ),
                None => bounds,
            };
        }
        if self.area.is_zero_sized() {
            self.dirty = false;
            return Ok(false);
        }

        eink.fill_solid(&self.area, BACKGROUND).unwrap();
        label.draw(&mut eink.clipped(&self.area)).unwrap();
        eink.flush_region(self.area).await?;
        self.dirty = false;
        Ok(true)
    }
}
