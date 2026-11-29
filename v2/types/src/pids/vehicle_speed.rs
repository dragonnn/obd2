use defmt::*;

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

    fn parse(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 7 {
            return Err(PidError::FrameToShort);
        }

        Ok(Self {
            vehicle_speed: data[3],
        })
    }

    fn into_error() -> PidError {
        PidError::VehicleSpeedPid
    }

    fn into_event(self) -> Pid {
        Pid::VehicleSpeedPid(self)
    }
}
