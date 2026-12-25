use embedded_graphics::{prelude::*, primitives::Rectangle};
use types::{BmsPid, Icu2Pid, OnBoardChargerPid};

use super::{
    BACKGROUND, Canvas, Car, Charge, FOREGROUND, Widget,
    drawing::{CONTENT_SIZE, line},
};
use crate::board::eink::PartialUpdateError;

#[derive(PartialEq)]
enum View {
    Car,
    Charge,
}

/// The car and charging views share the area above the status rows.
pub struct Panel {
    position: Point,
    car: Car,
    charge: Charge,
    active: View,
}

impl Panel {
    const SIZE: Size = Size::new(CONTENT_SIZE.width, CONTENT_SIZE.height + 1);
    const SEPARATOR_MARGIN: i32 = 6;

    pub fn new(x: i32, y: i32) -> Self {
        Self { position: Point::new(x, y), car: Car::new(0, 0), charge: Charge::new(0, 0), active: View::Car }
    }

    pub fn set_car(&mut self, pid: Option<&Icu2Pid>) {
        self.car.dirty |= self.active != View::Car;
        self.active = View::Car;
        self.car.set_doors(pid);
    }

    pub fn set_charge(&mut self, battery: Option<&BmsPid>, charger: Option<&OnBoardChargerPid>) {
        self.charge.dirty |= self.active != View::Charge;
        self.active = View::Charge;
        self.charge.set_readings(battery, charger);
    }
}

impl Widget for Panel {
    async fn draw(&mut self, eink: &mut impl Canvas) -> Result<bool, PartialUpdateError> {
        let area = Rectangle::new(self.position, Self::SIZE).intersection(&eink.bounding_box());
        if area.is_zero_sized() {
            return Ok(false);
        }

        let mut clipped = eink.clipped(&area);
        let target = &mut clipped.translated(self.position);
        let dirty = match self.active {
            View::Car if self.car.dirty => {
                self.car.draw(target).await?;
                &mut self.car.dirty
            }
            View::Charge if self.charge.dirty => {
                self.charge.draw(target).await?;
                &mut self.charge.dirty
            }
            _ => return Ok(false),
        };

        let bottom = Self::SIZE.height as i32 - 1;
        let left = Self::SEPARATOR_MARGIN;
        let right = Self::SIZE.width as i32 - 1 - Self::SEPARATOR_MARGIN;
        target.fill_solid(&Rectangle::new(Point::new(0, bottom), Size::new(Self::SIZE.width, 1)), BACKGROUND).unwrap();
        line(target, Point::new(left, bottom), Point::new(right, bottom), 1, FOREGROUND);

        // Keep the child dirty until the combined update succeeds.
        *dirty = true;
        eink.flush_region(area).await?;
        *dirty = false;
        Ok(true)
    }
}
