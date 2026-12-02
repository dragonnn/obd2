#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::Icu2Pid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};

impl PidTrait for Icu2Pid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x770));
        unwrap!(CanFrame::new(
            can_id,
            &[0x03, 0x22, 0xbc, 0x03, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 12 {
            return Err(PidError::FrameToShort);
        }

        let back_door_driver_side_open = data[7] & 0b00000001 != 0;
        let actuator_back_door_driver_side_unlock = data[7] & 0b00000010 != 0;
        let back_door_passenger_side_open = data[7] & 0b00000100 != 0;
        let actuator_back_door_passenger_side_unlock = data[7] & 0b00001000 != 0;
        let front_door_passenger_side_open = data[7] & 0b00010000 != 0;
        let front_door_driver_side_open = data[7] & 0b00100000 != 0;
        let trunk_open = data[7] & 0b10000000 != 0;

        let engine_hood_open = data[8] & 0b00000001 != 0;
        let driver_buckled = data[8] & 0b00000010 != 0;
        let passenger_buckled = data[8] & 0b00000100 != 0;
        let breaking_fluid = data[8] & 0b00010000 != 0;
        let ignition_1_on = data[8] & 0b00100000 != 0;
        let ignition_2_on = data[8] & 0b01000000 != 0;

        let signal_back_av = data[9] & 0b00000100 != 0;
        let ret = Self {
            back_door_driver_side_open,
            actuator_back_door_driver_side_unlock,
            back_door_passenger_side_open,
            actuator_back_door_passenger_side_unlock,
            front_door_passenger_side_open,
            front_door_driver_side_open,
            trunk_open,

            engine_hood_open,
            driver_buckled,
            passenger_buckled,
            breaking_fluid,
            ignition_1_on,
            ignition_2_on,
            signal_back_av,
        };

        //info!("Icu2Pid: {:?}", ret);
        Ok(ret)
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let mut data = [
            0x62, 0xbc, 0x03, 0xfd, 0xee, 0x20, 0x00, 0x00, 0x00, 0x04, 0x00, 0xaa, 0xaa,
        ];
        data[7] = u8::from(self.back_door_driver_side_open)
            | (u8::from(self.actuator_back_door_driver_side_unlock) << 1)
            | (u8::from(self.back_door_passenger_side_open) << 2)
            | (u8::from(self.actuator_back_door_passenger_side_unlock) << 3)
            | (u8::from(self.front_door_passenger_side_open) << 4)
            | (u8::from(self.front_door_driver_side_open) << 5)
            | (u8::from(self.trunk_open) << 7);
        data[8] = u8::from(self.engine_hood_open)
            | (u8::from(self.driver_buckled) << 1)
            | (u8::from(self.passenger_buckled) << 2)
            | (u8::from(self.breaking_fluid) << 4)
            | (u8::from(self.ignition_1_on) << 5)
            | (u8::from(self.ignition_2_on) << 6);
        data[9] = u8::from(self.signal_back_av) << 2;
        data.to_vec()
    }

    fn into_error() -> PidError {
        PidError::Icu2Pid
    }

    fn into_event(self) -> Pid {
        Pid::Icu2Pid(self)
    }

    fn period() -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
}
