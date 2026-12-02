#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::IceFuelRatePid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use embedded_can::{Frame as _, StandardId};
use num_traits::real::Real;

impl PidTrait for IceFuelRatePid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7df));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x01, 0x5E, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 7 {
            return Err(PidError::FrameToShort);
        }
        //info!("fuel rate: {=[u8]:#04x}", data);
        Ok(Self {
            fuel_rate: (data[3] as i32 * 256 + data[4] as i32) as f32 / 20.0,
        })
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let [high, low] = (Real::round(self.fuel_rate * 20.0) as u16).to_be_bytes();
        [0x04, 0x41, 0x5e, high, low, 0xaa, 0xaa, 0xaa].to_vec()
    }

    fn into_error() -> PidError {
        PidError::IceFuelRatePid
    }

    fn into_event(self) -> Pid {
        Pid::IceFuelRatePid(self)
    }
}
