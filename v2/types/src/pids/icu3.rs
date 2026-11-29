use defmt::*;

pub use crate::Icu3Pid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};

impl PidTrait for Icu3Pid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x770));
        unwrap!(CanFrame::new(
            can_id,
            &[0x03, 0x22, 0xbc, 0x10, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn parse(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 12 {
            return Err(PidError::FrameToShort);
        }

        let on_board_charger_wakeup_output = data[8] & 0b00010000 != 0;
        let ret = Self {
            on_board_charger_wakeup_output,
        };
        Ok(ret)
    }

    fn into_error() -> PidError {
        PidError::Icu3Pid
    }

    fn into_event(self) -> Pid {
        Pid::Icu3Pid(self)
    }

    fn period() -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
}
