//! Test the firmware widgets with the real rotated framebuffer and a recording panel.
#![cfg(test)]

use core::convert::Infallible;

use embassy_futures::block_on;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::Rectangle,
    text::{Alignment, Baseline, LineHeight, TextStyleBuilder},
};
use epdsi::graphics::buffer::{DisplayRotation, PageBuffer};
use profont::PROFONT_9_POINT;

#[path = "../../src/tasks/eink/status.rs"]
mod status;
#[path = "../../src/tasks/eink/widgets/mod.rs"]
mod widgets;
#[path = "../../src/board/eink/window.rs"]
mod window;

use widgets::{Text, Widget};

const WIDTH: u32 = 122;
const HEIGHT: u32 = 250;
const STRIDE: usize = WIDTH.div_ceil(8) as usize;

mod board {
    pub mod eink {
        pub use crate::{Eink, PartialUpdateError};
    }
}

#[derive(Debug)]
pub struct PartialUpdateError;

#[derive(Default)]
pub struct Eink {
    pixels: Vec<u8>,
    updates: Vec<Rectangle>,
    fail: bool,
}

impl Eink {
    fn new() -> Self {
        Self { pixels: vec![0; STRIDE * HEIGHT as usize], ..Self::default() }
    }

    async fn flush_region(&mut self, area: Rectangle) -> Result<(), PartialUpdateError> {
        if self.fail {
            return Err(PartialUpdateError);
        }
        let (x, y, w, h) = window::native(area, DisplayRotation::Rotate90);
        self.updates.push(Rectangle::new(Point::new(x as i32, y as i32), Size::new(w, h)));
        Ok(())
    }
}

impl OriginDimensions for Eink {
    fn size(&self) -> Size {
        Size::new(HEIGHT, WIDTH)
    }
}

impl DrawTarget for Eink {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<BinaryColor>>>(&mut self, pixels: I) -> Result<(), Infallible> {
        let mut frame = PageBuffer::new(&mut self.pixels, WIDTH, HEIGHT, 0);
        frame.set_rotation(DisplayRotation::Rotate90);
        frame.draw_iter(pixels)
    }
}

#[test]
fn native_windows_match_the_framebuffer_rotation() {
    use DisplayRotation::*;

    let area = Rectangle::new(Point::new(13, 7), Size::new(18, 11));
    for rotation in [Rotate0, Rotate90, Rotate180, Rotate270] {
        let mut pixels = vec![0; STRIDE * HEIGHT as usize];
        let mut frame = PageBuffer::new(&mut pixels, WIDTH, HEIGHT, 0);
        frame.set_rotation(rotation);
        frame.fill_solid(&area, BinaryColor::Off).unwrap();

        let (x, y, w, h) = window::native(area, rotation);
        let mut expected = vec![0; pixels.len()];
        let mut native = PageBuffer::new(&mut expected, WIDTH, HEIGHT, 0);
        let window = Rectangle::new(Point::new(x as i32, y as i32), Size::new(w, h));
        native.fill_solid(&window, BinaryColor::Off).unwrap();
        assert_eq!(pixels, expected, "{rotation:?}");
    }
}

#[test]
fn shorter_labels_clear_the_largest_area_and_leave_neighbors_alone() {
    for alignment in [Alignment::Left, Alignment::Center, Alignment::Right] {
        let style = TextStyleBuilder::new().alignment(alignment).baseline(Baseline::Top).build();
        let mut widget = Text::<64>::new(120, 6).with_alignment(alignment);
        let mut panel = Eink::new();
        let mut expected = Eink::new();
        for screen in [&mut panel, &mut expected] {
            Pixel(Point::new(120, 5), BinaryColor::Off).draw(screen).unwrap();
            Pixel(Point::new(120, 17), BinaryColor::Off).draw(screen).unwrap();
        }

        for label in ["Car", "Car: CheckCharging", "Off", "On", ""] {
            widget.set_text(label).unwrap();
            assert!(block_on(widget.draw(&mut panel)).unwrap());
            widget.set_text(label).unwrap();
            assert!(!block_on(widget.draw(&mut panel)).unwrap());

            let mut reference = Eink::new();
            reference.pixels.clone_from(&expected.pixels);
            let mut fresh = Text::<64>::new(120, 6).with_style(style);
            fresh.set_text(label).unwrap();
            block_on(fresh.draw(&mut reference)).unwrap();
            assert_eq!(panel.pixels, reference.pixels);
        }
        assert_eq!(panel.updates.len(), 5);
        assert_eq!(panel.updates[0].size, Size::new(11, 18));
        assert_eq!(panel.updates[1].size, Size::new(11, 108));
        assert!(panel.updates[2..].iter().all(|area| *area == panel.updates[1]));
        assert_eq!(panel.pixels, expected.pixels);
    }
}

#[test]
fn bottom_status_rows_keep_prefixes_and_clock_fixed() {
    let mut panel = Eink::new();
    let mut status = status::Status::new(panel.size());
    status.car.set_text("Car: CheckCharging").unwrap();
    status.dashboard.set_text("Dash: Off-RTPon").unwrap();
    status.radio.set_text("Sync: Search").unwrap();
    status.set_readings("-12.5 °C", 12, 34, 56);
    for label in [&mut status.car, &mut status.dashboard, &mut status.radio] {
        assert!(block_on(label.draw(&mut panel)).unwrap());
    }
    assert!(block_on(status.readings.draw(&mut panel)).unwrap());
    let initial = panel.pixels.clone();

    status.dashboard.set_text("Dash: Stop-WaitAck").unwrap();
    assert!(block_on(status.dashboard.draw(&mut panel)).unwrap());

    // At 90 degrees, each logical x coordinate occupies one native framebuffer row.
    let columns = |start, end| start * STRIDE..end * STRIDE;
    for range in [columns(6, 36), columns(136, 244)] {
        assert_eq!(panel.pixels[range.clone()], initial[range]);
    }
    assert_ne!(panel.pixels[columns(36, 114)], initial[columns(36, 114)]);

    status.set_readings("4.0 °C", 12, 34, 56);
    assert!(block_on(status.readings.draw(&mut panel)).unwrap());
    assert_eq!(panel.pixels[columns(196, 244)], initial[columns(196, 244)]);
    let window = |x, y, width| Rectangle::new(Point::new(x, y), Size::new(11, width));
    assert_eq!(
        panel.updates,
        [
            window(24, 6, 108),
            window(8, 6, 90),
            window(8, 136, 72),
            window(24, 136, 108),
            window(8, 6, 108),
            window(24, 136, 108),
        ]
    );
}

#[test]
fn footer_uses_glyph_width_and_one_refresh_for_both_lines() {
    let mut panel = Eink::new();
    let mut footer = Text::<24>::new(6, 98)
        .with_font(&PROFONT_9_POINT)
        .with_style(TextStyleBuilder::new().baseline(Baseline::Bottom).line_height(LineHeight::Pixels(16)).build());
    footer.set_text("-12.5 °C\n12:34:56").unwrap();
    block_on(footer.draw(&mut panel)).unwrap();
    assert_eq!(panel.updates, [Rectangle::new(Point::new(7, 6), Size::new(27, 48))]);
    assert!(panel.pixels.iter().any(|&byte| byte != 0));
    footer.set_text("").unwrap();
    block_on(footer.draw(&mut panel)).unwrap();
    assert_eq!(panel.updates[1], panel.updates[0]);
    assert!(panel.pixels.iter().all(|&byte| byte == 0));
}

#[test]
fn clips_edges_and_skips_invisible_labels() {
    let mut panel = Eink::new();
    let mut visible = Text::<8>::new(-2, 118);
    visible.set_text("ABC").unwrap();
    block_on(visible.draw(&mut panel)).unwrap();
    assert_eq!(panel.updates, [Rectangle::new(Point::new(0, 0), Size::new(4, 16))]);
    let mut hidden = Text::<8>::new(250, 0);
    hidden.set_text("ABC").unwrap();
    assert!(!block_on(hidden.draw(&mut panel)).unwrap());
    assert_eq!(panel.updates.len(), 1);
}

#[test]
fn failed_refresh_retries_even_with_the_same_value() {
    let mut panel = Eink::new();
    let mut widget = Text::<4>::new(6, 6);
    widget.set_text("test").unwrap();
    panel.fail = true;
    assert!(block_on(widget.draw(&mut panel)).is_err());
    panel.fail = false;
    widget.set_text("test").unwrap();
    assert!(block_on(widget.draw(&mut panel)).unwrap());
    assert_eq!(panel.updates, [Rectangle::new(Point::new(105, 6), Size::new(11, 24))]);
    assert!(widget.set_text("too long").is_err());
    assert!(!block_on(widget.draw(&mut panel)).unwrap());
}
