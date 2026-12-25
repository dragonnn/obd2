use embedded_graphics::{
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle, RoundedRectangle},
    text::Alignment,
};
use profont::{PROFONT_9_POINT, PROFONT_12_POINT, PROFONT_18_POINT};
use types::{BmsPid, OnBoardChargerPid};

use super::{
    BACKGROUND, Canvas, FOREGROUND as INK, Widget,
    drawing::{CONTENT_SIZE, line, text},
};
use crate::board::eink::PartialUpdateError;

pub struct Charge {
    position: Point,
    pub(super) dirty: bool,
    battery: Option<Battery>,
    input: Option<Input>,
}

#[derive(Debug, PartialEq)]
struct Battery {
    soc: f32,
    voltage: f32,
    current: f32,
    min_temp: f32,
    max_temp: f32,
    cell_voltage: f32,
    spread_mv: f32,
}

#[derive(Debug, PartialEq)]
struct Input {
    voltage: f32,
    current: f32,
    temperature: i8,
}

impl Charge {
    pub fn new(x: i32, y: i32) -> Self {
        Self { position: Point::new(x, y), battery: None, input: None, dirty: true }
    }

    pub fn set_readings(&mut self, battery: Option<&BmsPid>, charger: Option<&OnBoardChargerPid>) {
        let battery = battery.map(|b| Battery {
            soc: b.hv_soc,
            voltage: b.hv_dc_voltage,
            current: b.hv_battery_current,
            min_temp: b.hv_min_temp,
            max_temp: b.hv_max_temp,
            cell_voltage: (b.hv_min_cell_voltage + b.hv_max_cell_voltage) / 2.0,
            spread_mv: (b.hv_max_cell_voltage - b.hv_min_cell_voltage) * 1000.0,
        });
        let input = charger.map(|c| Input {
            voltage: c.ac_input_voltage_rms,
            current: c.ac_input_current,
            temperature: c.obc_temperature_a,
        });
        if self.battery != battery || self.input != input {
            self.battery = battery;
            self.input = input;
            self.dirty = true;
        }
    }

    fn draw_header(&self, target: &mut impl Canvas) {
        let battery = Rectangle::new(Point::new(6, 3), Size::new(98, 31));
        RoundedRectangle::with_equal_corners(battery, Size::new(5, 5))
            .into_styled(PrimitiveStyle::with_stroke(INK, 2))
            .draw(target)
            .unwrap();
        target.fill_solid(&Rectangle::new(Point::new(105, 12), Size::new(4, 13)), INK).unwrap();
        let soc = self.battery.as_ref().map(|b| heapless::format!(12; "{:.1}%", b.soc).unwrap());
        text(target, soc.as_deref().unwrap_or("--%"), Point::new(55, 15), &PROFONT_18_POINT, Alignment::Center, INK);
        if let Some(b) = &self.battery {
            let width = (b.soc.clamp(0.0, 100.0) * 0.88) as u32;
            target.fill_solid(&Rectangle::new(Point::new(11, 27), Size::new(width, 3)), INK).unwrap();
            // The BMS reports negative current into the pack. Show the magnitude and direction separately.
            if b.current != 0.0 {
                let (tip, tail) = if b.current < 0.0 { (115, 137) } else { (137, 115) };
                let head = tip + (tail - tip) / 3;
                line(target, Point::new(tail, 18), Point::new(tip, 18), 3, INK);
                for y in [11, 25] {
                    line(target, Point::new(head, y), Point::new(tip, 18), 3, INK);
                }
            }
        }
        let power = self
            .battery
            .as_ref()
            .map(|b| heapless::format!(16; "{:.2}", (b.voltage * b.current).abs() / 1000.0).unwrap());
        let power = power.as_deref().unwrap_or("--");
        if self.input.is_some() {
            // The AC plug stays dark when no charger sample is available.
            for x in [148, 156] {
                line(target, Point::new(x, 8), Point::new(x, 13), 2, INK);
            }
            target.fill_solid(&Rectangle::new(Point::new(145, 14), Size::new(15, 7)), INK).unwrap();
            line(target, Point::new(148, 22), Point::new(156, 22), 3, INK);
            line(target, Point::new(152, 22), Point::new(152, 28), 3, INK);
        }
        let font = if power.len() <= 5 { &PROFONT_18_POINT } else { &PROFONT_12_POINT };
        text(target, power, Point::new(224, 18), font, Alignment::Right, INK);
        text(target, "kW", Point::new(243, 20), &PROFONT_12_POINT, Alignment::Right, INK);
    }
}

impl Widget for Charge {
    async fn draw(&mut self, eink: &mut impl Canvas) -> Result<bool, PartialUpdateError> {
        if !self.dirty {
            return Ok(false);
        }
        let area = Rectangle::new(self.position, CONTENT_SIZE).intersection(&eink.bounding_box());
        if area.is_zero_sized() {
            self.dirty = false;
            return Ok(false);
        }
        eink.fill_solid(&area, BACKGROUND).unwrap();
        let mut clipped = eink.clipped(&area);
        let target = &mut clipped.translated(self.position);

        // Leave extra clearance for the printed bezel above the battery.
        self.draw_header(&mut target.translated(Point::new(0, 6)));

        let dc = self.battery.as_ref().map(|b| heapless::format!(32; "{:.1}V {:.1}A", b.voltage, b.current).unwrap());
        let pack =
            self.battery.as_ref().map(|b| heapless::format!(24; "{:.0}..{:.0}°C", b.min_temp, b.max_temp).unwrap());
        let cell = self.battery.as_ref().map(|b| heapless::format!(24; "{:.2}V", b.cell_voltage).unwrap());
        let spread = self.battery.as_ref().map(|b| heapless::format!(24; "{:.0}mV", b.spread_mv).unwrap());
        let ac = self.input.as_ref().map(|c| heapless::format!(32; "{:.0}V {:.1}A", c.voltage, c.current).unwrap());
        let obc = self.input.as_ref().map(|c| heapless::format!(16; "{}°C", c.temperature).unwrap());

        line(target, Point::new(125, 40), Point::new(125, 77), 1, INK);
        for (x, y, label, value) in [
            (6, 46, "DC", dc.as_deref()),
            (6, 59, "PACK", pack.as_deref()),
            (6, 72, "CELL", cell.as_deref()),
            (135, 46, "AC", ac.as_deref()),
            (135, 59, "OBC", obc.as_deref()),
            (135, 72, "SPREAD", spread.as_deref()),
        ] {
            text(target, label, Point::new(x, y), &PROFONT_9_POINT, Alignment::Left, INK);
            text(target, value.unwrap_or("--"), Point::new(x + 108, y), &PROFONT_9_POINT, Alignment::Right, INK);
        }

        eink.flush_region(area).await?;
        self.dirty = false;
        Ok(true)
    }
}
