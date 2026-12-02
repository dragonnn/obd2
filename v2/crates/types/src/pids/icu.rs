#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::IcuPid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};
use num_traits::real::Real;

fn mileage_to_bytes(mileage: f32) -> [u8; 3] {
    // The offsets place the split between byte values halfway across the gaps
    // left by the lower bytes at their maximum values.
    let high = ((mileage + 6.425) / 6553.6) as u8;
    let high_mileage = f32::from(high) * 6553.6;
    let middle = ((mileage - high_mileage + 0.025) / 25.55) as u8;
    let base = high_mileage + f32::from(middle) * 25.55;
    let low = Real::round((mileage - base) * 10.0) as u8;
    [high, middle, low]
}

impl PidTrait for IcuPid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x770));
        //unwrap!(CanFrame::new(can_id, &[0x03, 0x22, 0xbc, 0x03, 0x00, 0x00, 0x00, 0x00]))
        unwrap!(CanFrame::new(
            can_id,
            &[0x03, 0x22, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 18 {
            return Err(PidError::FrameToShort);
        }

        let bat_discharge_warning_first_event_milage =
            data[7] as f32 * 6553.6 + data[8] as f32 * 25.55 + data[9] as f32 * 0.1;
        let bat_discharge_warning_first_event_soc = data[10];
        let bat_discharge_warning_final_event_milage =
            data[11] as f32 * 6553.6 + data[12] as f32 * 25.55 + data[13] as f32 * 0.1;
        let bat_discharge_warning_final_event_soc = data[14];
        let ret = Self {
            bat_discharge_warning_first_event_milage,
            bat_discharge_warning_first_event_soc,
            bat_discharge_warning_final_event_milage,
            bat_discharge_warning_final_event_soc,
        };
        //info!("IcuPid: {:?}", ret);
        Ok(ret)
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let mut data = [
            0x62, 0x00, 0x0b, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x43, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa,
        ];
        data[7..10].copy_from_slice(&mileage_to_bytes(
            self.bat_discharge_warning_first_event_milage,
        ));
        data[10] = self.bat_discharge_warning_first_event_soc;
        data[11..14].copy_from_slice(&mileage_to_bytes(
            self.bat_discharge_warning_final_event_milage,
        ));
        data[14] = self.bat_discharge_warning_final_event_soc;
        data.to_vec()
    }

    fn into_error() -> PidError {
        PidError::IcuPid
    }

    fn into_event(self) -> Pid {
        Pid::IcuPid(self)
    }

    fn period() -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
}
