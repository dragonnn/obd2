use defmt::*;

pub use crate::IceFuelRatePid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use embedded_can::{Frame as _, StandardId};

impl PidTrait for IceFuelRatePid {
    fn request() -> CanFrame {
        //[0x04, 0x41, 0x5e, 0x00, 0x27, 0xaa, 0xaa, 0xaa]
        let can_id = unwrap!(StandardId::new(0x7df));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x01, 0x5E, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn parse(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 7 {
            return Err(PidError::FrameToShort);
        }
        //info!("fuel rate: {=[u8]:#04x}", data);
        Ok(Self {
            fuel_rate: (data[3] as i32 * 256 + data[4] as i32) as f32 / 20.0,
        })
    }

    fn into_error() -> PidError {
        PidError::IceFuelRatePid
    }

    fn into_event(self) -> Pid {
        Pid::IceFuelRatePid(self)
    }
}
