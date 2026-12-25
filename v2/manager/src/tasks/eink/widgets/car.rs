use embedded_graphics::{prelude::*, primitives::Rectangle, text::Alignment};
use profont::PROFONT_9_POINT;
use types::Icu2Pid;

use super::{
    BACKGROUND, Canvas, FOREGROUND as INK, Widget,
    drawing::{CONTENT_SIZE, line, text},
};
use crate::board::eink::PartialUpdateError;

#[derive(Debug, Default, PartialEq, Clone, Copy)]
struct Doors {
    driver: [bool; 2],
    passenger: [bool; 2],
    hood: bool,
    trunk: bool,
}

impl From<&Icu2Pid> for Doors {
    fn from(pid: &Icu2Pid) -> Self {
        Self {
            driver: [pid.front_door_driver_side_open, pid.back_door_driver_side_open],
            passenger: [pid.front_door_passenger_side_open, pid.back_door_passenger_side_open],
            hood: pid.engine_hood_open,
            trunk: pid.trunk_open,
        }
    }
}

pub struct Car {
    position: Point,
    doors: Option<Doors>,
    pub(super) dirty: bool,
}

impl Car {
    pub fn new(x: i32, y: i32) -> Self {
        Self { position: Point::new(x, y), doors: None, dirty: true }
    }

    pub fn set_doors(&mut self, pid: Option<&Icu2Pid>) {
        let doors = pid.map(Doors::from);
        if self.doors != doors {
            self.doors = doors;
            self.dirty = true;
        }
    }
}

impl Widget for Car {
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

        let state = match self.doors {
            None => "NO DATA",
            Some(d) if d == Doors::default() => "CLOSED",
            Some(_) => "OPEN",
        };
        let doors = self.doors.unwrap_or_default();
        // With the nose pointing left, the driver's side of a left-hand-drive car is below the roof.
        for (side, open) in [(-1, doors.passenger), (1, doors.driver)] {
            let p = |x, y| Point::new(x, 40 + y * side);
            let mut stroke = |points: &[(i32, i32)]| {
                for &[(x, y), (u, v)] in points.array_windows() {
                    line(target, p(x, y), p(u, v), 2, INK);
                }
            };

            // Rounded bonnet, shoulder, and the flatter edge of the hatch.
            stroke(&[(54, 0), (55, 9), (58, 16), (63, 22), (70, 26), (82, 27), (104, 26)]);
            stroke(&[(163, 26), (177, 27), (187, 25), (192, 22), (194, 14), (195, 0)]);
            stroke(&[(59, 13), (63, 17), (70, 21)]);
            stroke(&[(191, 12), (190, 18), (186, 21)]);
            stroke(&[(97, 26), (102, 32), (105, 32), (104, 26)]);

            // Curved front and rear glass. The roof and body keep the panel background.
            for y in 0i32..=20 {
                let bow = y * y / 72;
                line(target, p(90 + bow, y), p(111 + bow / 2 - (y - 16).max(0) * 4, y), 1, INK);
                if y <= 18 {
                    line(target, p(165 - y / 6 + (y - 16).max(0) * 2, y), p(182 - y * y / 90, y), 1, INK);
                }
            }
            // Split side windows and independently hinged doors, front to rear.
            for (hinge, end, raised) in [(104, 136, open[0]), (138, 163, open[1])] {
                if raised {
                    let tip = end - 3;
                    line(target, p(hinge, 26), p(tip, 38), 3, INK);
                    line(target, p(tip, 38), p(tip + 1, 35), 2, INK);
                    line(target, p(hinge, 26), p(hinge + 9, 17), 1, INK);
                    line(target, p(hinge + 9, 17), p(end, 17), 1, INK);
                    line(target, p(end, 17), p(end, 26), 1, INK);
                } else {
                    line(target, p(hinge - 1, 26), p(end + 1, 26), 2, INK);
                    for y in 18..=23 {
                        let inset = if hinge == 104 { (24 - y) * 2 } else { 1 };
                        line(target, p(hinge + inset, y), p(end - 1, y), 1, INK);
                    }
                }
            }
        }

        text(target, state, Point::new(138, 40), &PROFONT_9_POINT, Alignment::Center, INK);
        for (open, x, label) in [(doors.hood, 25, "HOOD"), (doors.trunk, 224, "BOOT")] {
            if open {
                let area = Rectangle::with_center(Point::new(x, 40), Size::new(34, 17));
                target.fill_solid(&area, INK).unwrap();
                text(target, label, area.center(), &PROFONT_9_POINT, Alignment::Center, BACKGROUND);
            }
        }

        eink.flush_region(area).await?;
        self.dirty = false;
        Ok(true)
    }
}
