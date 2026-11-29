use defmt::*;

pub use crate::IceTemperaturePid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};

impl PidTrait for IceTemperaturePid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7df));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x01, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn parse(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 7 {
            return Err(PidError::FrameToShort);
        }

        Ok(Self {
            temperature: (data[3] as i8 - 40) as f32,
        })
    }

    fn into_error() -> PidError {
        PidError::IceTemperaturePid
    }

    fn into_event(self) -> Pid {
        Pid::IceTemperaturePid(self)
    }

    fn period() -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
}
