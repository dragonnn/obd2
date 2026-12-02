#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::{Gear, TransaxlePid};
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use embedded_can::{Frame as _, StandardId};
use num_traits::real::Real;

impl PidTrait for TransaxlePid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7e1));
        unwrap!(CanFrame::new(
            can_id,
            &[0x03, 0x22, 0x01, 0xa4, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 36 {
            return Err(PidError::FrameToShort);
        }

        let gear_byte = data[16];

        let gear = match gear_byte {
            04 => Gear::PN,
            69 => Gear::R,
            68 => Gear::D1,
            39 => Gear::D2,
            24 => Gear::D3,
            16 => Gear::D4,
            12 => Gear::D5,
            09 => Gear::D6,
            _ => {
                error!("unknown gear byte: {}", gear_byte);
                Gear::U
            }
        };

        let clutch1_temp = ((data[32] as u16 * 256) + data[33] as u16) as i16 as f32;
        let clutch2_temp = ((data[34] as u16 * 256) + data[35] as u16) as i16 as f32;

        Ok(Self {
            gear,
            clutch1_temp,
            clutch2_temp,
        })
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let mut data = [
            0x62, 0x01, 0xa4, 0xff, 0xff, 0xe0, 0x00, 0x00, 0x00, 0x00, 0x31, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc7, 0x0b, 0x01, 0x01, 0x00, 0x00,
            0xf0, 0xfc, 0x00, 0xff, 0x00, 0x19, 0x01, 0x0f, 0x80,
        ];
        data[16] = match self.gear {
            Gear::PN => 4,
            Gear::R => 69,
            Gear::D1 => 68,
            Gear::D2 => 39,
            Gear::D3 => 24,
            Gear::D4 => 16,
            Gear::D5 => 12,
            Gear::D6 => 9,
            Gear::U => 0,
        };
        data[32..34].copy_from_slice(&(Real::round(self.clutch1_temp) as i16).to_be_bytes());
        data[34..36].copy_from_slice(&(Real::round(self.clutch2_temp) as i16).to_be_bytes());
        data.to_vec()
    }

    fn into_error() -> PidError {
        PidError::TransaxlePid
    }

    fn into_event(self) -> Pid {
        Pid::TransaxlePid(self)
    }
}
