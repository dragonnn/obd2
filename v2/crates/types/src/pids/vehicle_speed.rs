#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::VehicleSpeedPid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use embedded_can::{Frame as _, StandardId};

impl PidTrait for VehicleSpeedPid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7df));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x01, 0x0d, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 7 {
            return Err(PidError::FrameToShort);
        }

        Ok(Self {
            vehicle_speed: data[3],
        })
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        [0x03, 0x41, 0x0d, self.vehicle_speed, 0, 0, 0].to_vec()
    }

    fn into_error() -> PidError {
        PidError::VehicleSpeedPid
    }

    fn into_event(self) -> Pid {
        Pid::VehicleSpeedPid(self)
    }
}
