#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::HybridDcDcPid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use embedded_can::{Frame as _, StandardId};

impl PidTrait for HybridDcDcPid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7e2));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x21, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 7 {
            return Err(PidError::FrameToShort);
        }
        Ok(Self {
            gear: data[2] as i32,
        })
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        [0, 0, self.gear.clamp(0, 255) as u8, 0, 0, 0, 0].to_vec()
    }

    fn into_error() -> PidError {
        PidError::HybridDcDcPid
    }

    fn into_event(self) -> Pid {
        Pid::HybridDcDcPid(self)
    }
}
