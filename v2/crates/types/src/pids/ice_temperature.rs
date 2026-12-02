#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::IceTemperaturePid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};
use num_traits::real::Real;

impl PidTrait for IceTemperaturePid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7df));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x01, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 7 {
            return Err(PidError::FrameToShort);
        }

        Ok(Self {
            temperature: data[3].wrapping_sub(40) as i8 as f32,
        })
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let temperature = (Real::round(self.temperature) as i8 as u8).wrapping_add(40);
        [0x03, 0x41, 0x05, temperature, 0xaa, 0xaa, 0xaa].to_vec()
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
