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

#[path = "../../src/tasks/eink/debug.rs"]
mod debug;
#[path = "../../src/tasks/eink/status.rs"]
mod status;
#[path = "../../src/tasks/eink/widgets/mod.rs"]
mod widgets;
#[path = "../../src/board/eink/window.rs"]
mod window;

use widgets::{Car, Charge, Panel, Text, Widget};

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
fn debug_label_tracks_core_debug_and_rtt_progress() {
    let mut monitor = debug::DebugMonitor::default();
    assert_eq!(monitor.observe(false, 0, 40, 0), "");
    assert_eq!(monitor.observe(true, 60, 60, 20_000), "DBG");
    assert_eq!(monitor.observe(true, 60, 90, 30_000), "DBG");
    assert_eq!(monitor.observe(true, 90, 120, 40_000), "DBG");
    assert_eq!(monitor.observe(true, 90, 130, 49_999), "DBG");
    assert_eq!(monitor.observe(true, 90, 12, 50_000), "DRT"); // writer wrapped
    assert_eq!(monitor.observe(true, 12, 16, 51_000), "DBG"); // reader resumed
    assert_eq!(monitor.observe(true, 12, 16, 61_000), "DRT");
    assert_eq!(monitor.observe(true, 16, 16, 62_000), "DBG"); // drained
    assert_eq!(monitor.observe(true, 16, 40, 75_000), "DBG");
    assert_eq!(monitor.observe(true, 16, 45, 85_000), "DRT");
    assert_eq!(monitor.observe(false, 16, 45, 86_000), "");
    assert_eq!(monitor.observe(true, 16, 45, 96_000), "DBG"); // fresh session
}

#[test]
fn debug_label_fits_beside_sync_and_only_refreshes_on_change() {
    let mut panel = Eink::new();
    let mut status = status::Status::new(panel.size());
    status.radio.set_text("Sync: Search").unwrap();
    block_on(status.radio.draw(&mut panel)).unwrap();
    let initial = panel.pixels.clone();

    status.debug.set_text("DBG").unwrap();
    assert!(block_on(status.debug.draw(&mut panel)).unwrap());
    assert_eq!(panel.updates[1], Rectangle::new(Point::new(8, 226), Size::new(11, 18)));
    status.debug.set_text("DBG").unwrap();
    assert!(!block_on(status.debug.draw(&mut panel)).unwrap());
    status.debug.set_text("DRT").unwrap();
    assert!(block_on(status.debug.draw(&mut panel)).unwrap());
    assert_eq!(panel.updates[2], panel.updates[1]);
    status.debug.set_text("").unwrap();
    assert!(block_on(status.debug.draw(&mut panel)).unwrap());
    assert_eq!(panel.pixels, initial);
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

fn lit(panel: &Eink, x: usize, y: usize) -> bool {
    let native_x = WIDTH as usize - 1 - y;
    panel.pixels[x * STRIDE + native_x / 8] & (0x80 >> (native_x % 8)) != 0
}

#[test]
fn icu2_open_bits_move_only_the_corresponding_panels() {
    use types::{Icu2Pid, pids::PidTrait};

    let mut eink = Eink::new();
    let mut panel = Panel::new(0, 0);
    let update = |panel: &mut Panel, eink: &mut Eink, doors, hood| {
        let data = [0x62, 0xbc, 0x03, 0, 0, 0, 0, doors, hood, 0, 0, 0];
        let pid = Icu2Pid::from_bytes(&data).unwrap();
        panel.set_car(Some(&pid));
        block_on(panel.draw(eink)).unwrap()
    };
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    let unknown = eink.pixels.clone();
    assert!(update(&mut panel, &mut eink, 0, 0));
    assert_ne!(unknown, eink.pixels);
    let closed = eink.pixels.clone();
    // Unlocking the rear doors, buckling up or switching ignition is not opening a door.
    assert!(!update(&mut panel, &mut eink, 0x0a, 0x66));

    // Nose points left, driver's doors below. Probe door tips and the boot/hood indicators.
    let openings = [
        (0x01, 0, 160, 78),
        (0x20, 0, 133, 78),
        (0x04, 0, 160, 2),
        (0x10, 0, 133, 2),
        (0x80, 0, 211, 34),
        (0, 1, 12, 34),
    ];
    for (doors, hood, _, _) in openings {
        assert!(update(&mut panel, &mut eink, doors, hood));
        for (d, h, x, y) in openings {
            assert_eq!(lit(&eink, x, y), (doors, hood) == (d, h));
        }
    }
    assert!(update(&mut panel, &mut eink, 0xb5, 1));
    assert!(openings.iter().all(|&(_, _, x, y)| lit(&eink, x, y)));
    assert!(update(&mut panel, &mut eink, 0, 0));
    assert_eq!(eink.pixels, closed);
}

#[test]
fn parked_car_keeps_the_last_door_positions_during_footer_updates() {
    use types::Icu2Pid;

    let mut eink = Eink::new();
    let mut panel = Panel::new(0, 0);
    let mut status = status::Status::new(eink.size());
    let pid = Icu2Pid { front_door_driver_side_open: true, ..Default::default() };
    panel.set_car(Some(&pid));
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    status.car.set_text("Car: Shutdown").unwrap();
    assert!(block_on(status.car.draw(&mut eink)).unwrap());
    assert!(!block_on(panel.draw(&mut eink)).unwrap());
    assert!(lit(&eink, 133, 78));
    assert!(!lit(&eink, 133, 2));
    let parked = eink.pixels.clone();
    for second in 0..7 {
        status.set_readings("23.5 °C", 12, 34, second);
        assert!(block_on(status.readings.draw(&mut eink)).unwrap());
        assert!(!block_on(panel.draw(&mut eink)).unwrap());
    }
    // The top 82 logical rows occupy bytes 5..16 of each native row.
    let (before_rows, _) = parked.as_chunks::<STRIDE>();
    let (after_rows, _) = eink.pixels.as_chunks::<STRIDE>();
    for (before, after) in before_rows.iter().zip(after_rows) {
        assert_eq!(&before[5..], &after[5..]);
    }
    panel.set_car(Some(&Icu2Pid::default()));
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert!(!lit(&eink, 133, 78));
}

#[test]
fn switching_charging_views_preserves_status_and_retries_failed_updates() {
    use types::{BmsPid, OnBoardChargerPid};

    let mut eink = Eink::new();
    let mut panel = Panel::new(0, 0);
    let mut status = status::Status::new(eink.size());
    status.car.set_text("Car: CheckCharging").unwrap();
    block_on(status.car.draw(&mut eink)).unwrap();
    let charger = OnBoardChargerPid {
        ac_input_voltage_rms: 231.,
        ac_input_current: 15.5,
        obc_temperature_a: 34,
        ..Default::default()
    };
    let battery = |soc| BmsPid {
        hv_soc: soc,
        hv_dc_voltage: 385.4,
        hv_battery_current: -8.8,
        hv_min_cell_voltage: 3.88,
        hv_max_cell_voltage: 3.90,
        hv_min_temp: 17.,
        hv_max_temp: 25.,
        ..Default::default()
    };
    panel.set_car(None);
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    let idle = eink.pixels.clone();
    panel.set_charge(Some(&battery(50.)), Some(&charger));
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert!((0..8).all(|y| !lit(&eink, 54, y)));
    assert!(lit(&eink, 54, 8));
    assert!(lit(&eink, 54, 34));
    assert!(!lit(&eink, 55, 34));
    panel.set_charge(Some(&battery(60.)), Some(&charger));
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert!(lit(&eink, 55, 34));
    let complete = eink.pixels.clone();
    panel.set_charge(Some(&battery(60.)), None);
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert_ne!(eink.pixels, complete);
    eink.fail = true;
    panel.set_charge(Some(&battery(60.)), Some(&charger));
    assert!(block_on(panel.draw(&mut eink)).is_err());
    eink.fail = false;
    panel.set_charge(Some(&battery(60.)), Some(&charger));
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert_eq!(eink.pixels, complete);
    panel.set_charge(Some(&battery(60.)), Some(&charger));
    assert!(!block_on(panel.draw(&mut eink)).unwrap());
    panel.set_car(None);
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert_eq!(eink.pixels, idle);
    panel.set_charge(Some(&battery(60.)), Some(&charger));
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert_eq!(eink.pixels, complete);
    assert!(eink.updates[1..].iter().all(|area| *area == Rectangle::new(Point::new(40, 0), Size::new(82, 250))));
}

#[test]
fn car_retries_failed_updates_and_clears_stale_doors() {
    let mut eink = Eink::new();
    let mut panel = Panel::new(0, 0);
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    let unknown = eink.pixels.clone();
    let pid = types::Icu2Pid { trunk_open: true, ..Default::default() };
    panel.set_car(Some(&pid));
    eink.fail = true;
    assert!(block_on(panel.draw(&mut eink)).is_err());
    eink.fail = false;
    panel.set_car(Some(&pid));
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert_ne!(eink.pixels, unknown);
    panel.set_car(None);
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert_eq!(eink.pixels, unknown);
}

#[test]
fn panel_clips_both_views_at_their_anchor() {
    let mut eink = Eink::new();
    let mut car = Panel::new(-10, 4);
    let mut charge = Panel::new(10, 50);
    charge.set_charge(None, None);
    assert!(block_on(car.draw(&mut eink)).unwrap());
    assert!(block_on(charge.draw(&mut eink)).unwrap());
    assert_eq!(
        eink.updates,
        [Rectangle::new(Point::new(36, 0), Size::new(82, 240)), Rectangle::new(Point::new(0, 10), Size::new(72, 240)),]
    );
    assert!(!block_on(Panel::new(250, 0).draw(&mut eink)).unwrap());
    assert!(!block_on(Panel::new(0, 122).draw(&mut eink)).unwrap());
    assert_eq!(eink.updates.len(), 2);
}

#[test]
fn panel_draws_the_same_inset_separator_for_both_views() {
    let mut eink = Eink::new();
    let mut panel = Panel::new(0, 3);
    for charging in [false, true] {
        if charging {
            panel.set_charge(None, None);
        }
        assert!(block_on(panel.draw(&mut eink)).unwrap());
        for x in 0..250 {
            assert_eq!(lit(&eink, x, 84), (6..244).contains(&x));
        }
    }
}

#[test]
fn standalone_widgets_match_panel_content_and_refresh_independently() {
    use types::{BmsPid, Icu2Pid};

    fn check(widget: &mut impl Widget, panel: &mut Panel, standalone: &mut Eink) {
        let mut composed = Eink::new();
        assert!(block_on(panel.draw(&mut composed)).unwrap());
        assert_eq!(composed.updates.len(), 1);
        assert!(block_on(widget.draw(standalone)).unwrap());
        assert!(!block_on(widget.draw(standalone)).unwrap());
        assert_eq!(standalone.updates, [Rectangle::new(Point::new(41, 0), Size::new(81, 250))]);
        for x in 0..250 {
            for y in 0..81 {
                assert_eq!(lit(standalone, x, y), lit(&composed, x, y));
            }
            assert!(!lit(standalone, x, 81));
        }
    }

    let mut panel = Panel::new(0, 0);
    let doors = Icu2Pid { trunk_open: true, ..Default::default() };
    let mut car = Car::new(0, 0);
    car.set_doors(Some(&doors));
    panel.set_car(Some(&doors));
    let mut eink = Eink::new();
    check(&mut car, &mut panel, &mut eink);
    car.set_doors(Some(&doors));
    assert!(!block_on(car.draw(&mut eink)).unwrap());
    car.set_doors(None);
    assert!(block_on(car.draw(&mut eink)).unwrap());

    let battery = BmsPid { hv_soc: 60., ..Default::default() };
    let mut charge = Charge::new(0, 0);
    charge.set_readings(Some(&battery), None);
    panel.set_charge(Some(&battery), None);
    let mut eink = Eink::new();
    check(&mut charge, &mut panel, &mut eink);
    charge.set_readings(Some(&battery), None);
    assert!(!block_on(charge.draw(&mut eink)).unwrap());
    charge.set_readings(None, None);
    assert!(block_on(charge.draw(&mut eink)).unwrap());
}

#[test]
fn standalone_widgets_retry_and_clip_at_their_anchor() {
    fn check(widget: &mut impl Widget) {
        let mut eink = Eink::new();
        eink.fail = true;
        assert!(block_on(widget.draw(&mut eink)).is_err());
        eink.fail = false;
        assert!(block_on(widget.draw(&mut eink)).unwrap());
        assert_eq!(eink.updates, [Rectangle::new(Point::new(37, 0), Size::new(81, 240))]);
    }

    check(&mut Car::new(-10, 4));
    check(&mut Charge::new(-10, 4));
}

#[test]
fn panel_refreshes_once_when_only_the_separator_is_visible() {
    let mut eink = Eink::new();
    let mut panel = Panel::new(0, -81);
    assert!(block_on(panel.draw(&mut eink)).unwrap());
    assert!(!block_on(panel.draw(&mut eink)).unwrap());
    assert_eq!(eink.updates, [Rectangle::new(Point::new(121, 0), Size::new(1, 250))]);
    for x in 0..250 {
        assert_eq!(lit(&eink, x, 0), (6..244).contains(&x));
    }
}
