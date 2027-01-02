use embedded_graphics::{prelude::Size, text::Alignment};
use profont::PROFONT_9_POINT;

use super::widgets::Text;

pub(super) struct Status {
    pub car: Text,
    pub dashboard: Text,
    pub radio: Text,
    pub readings: Text<24>,
    pub debug: Text<3>,
}

impl Status {
    pub fn new(size: Size) -> Self {
        let glyph = PROFONT_9_POINT.character_size;
        let margin = 6;
        // The right column fits "-12.5 °C  12:34:56". Both status columns start at fixed x positions.
        let right_column = size.width as i32 - margin - 18 * glyph.width as i32;
        let bottom = size.height as i32 - 8 - glyph.height as i32;
        let top = bottom - glyph.height.next_multiple_of(8) as i32;
        let label = |x, y| Text::new(x, y).with_font(&PROFONT_9_POINT).with_alignment(Alignment::Left);
        Self {
            car: label(margin, top),
            dashboard: label(margin, bottom),
            radio: label(right_column, bottom),
            debug: Text::new(size.width as i32 - margin - 3 * glyph.width as i32, bottom),
            readings: Text::new(right_column, top).with_alignment(Alignment::Left),
        }
    }

    pub fn set_readings(&mut self, temperature: &str, hour: u32, minute: u32, second: u32) {
        // Pad by glyphs so the clock stays put as the temperature changes.
        let line = heapless::format!(24; "{temperature:<8}  {hour:02}:{minute:02}:{second:02}").unwrap();
        self.readings.set_text(&line).unwrap();
    }
}
