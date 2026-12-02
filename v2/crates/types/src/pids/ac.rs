#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::AcPid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};
use num_traits::real::Real;

impl PidTrait for AcPid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7b3));
        unwrap!(CanFrame::new(
            can_id,
            &[0x03, 0x22, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 36 {
            return Err(PidError::FrameToShort);
        }

        let vehicle_front_temp = (data[8] as f32 / 255.0) * (87.5 + 40.0) - 40.0;
        let surround_temp = (data[9] as f32 / 255.0) * (87.5 + 40.0) - 40.0;
        let evaporator_temp = (data[10] as f32 / 255.0) * (87.5 + 40.0) - 40.0;

        let driver_mixing_air = (data[12] as f32 / 255.0) * 100.0;
        let passenger_air_direction = (data[13] as f32 / 255.0) * 100.0;

        let passenger_mixing_air = (data[15] as f32 / 255.0) * 100.0;
        let air_direction = (data[16] as f32 / 255.0) * 100.0;
        let input = (data[18] as f32 / 255.0) * 100.0;
        let humidity = data[28];
        let defrost_open = (data[29] as f32 / 255.0) * 100.0;

        let driver_vent_temp = (data[30] as f32 / 255.0) * (87.5 + 40.0) - 40.0;
        let driver_floor_temp = (data[31] as f32 / 255.0) * (87.5 + 40.0) - 40.0;
        let speed = data[32];
        let ice_cooling_temp = (data[33] as f32 / 255.0) * (143.25 + 48.0) - 48.0;

        let compressor_on = data[35] != 0;

        let ret = Self {
            vehicle_front_temp,
            surround_temp,
            evaporator_temp,
            driver_mixing_air,
            passenger_air_direction,
            passenger_mixing_air,
            air_direction,
            input,
            humidity,
            defrost_open,
            driver_vent_temp,
            driver_floor_temp,
            speed,
            ice_cooling_temp,
            compressor_on,
        };

        Ok(ret)
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let mut data = [
            0x62, 0x01, 0x00, 0x7f, 0xd0, 0x07, 0xe8, 0xff, 0xff, 0x00, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xaa, 0x12, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0x70, 0x31, 0xff, 0x01, 0xff,
        ];
        let encode_temperature = |temp| Real::round((temp + 40.0) * 255.0 / 127.5) as u8;
        let encode_percent = |percent| Real::round(percent * 255.0 / 100.0) as u8;

        data[8] = encode_temperature(self.vehicle_front_temp);
        data[9] = encode_temperature(self.surround_temp);
        data[10] = encode_temperature(self.evaporator_temp);
        data[12] = encode_percent(self.driver_mixing_air);
        data[13] = encode_percent(self.passenger_air_direction);
        data[15] = encode_percent(self.passenger_mixing_air);
        data[16] = encode_percent(self.air_direction);
        data[18] = encode_percent(self.input);
        data[28] = self.humidity;
        data[29] = encode_percent(self.defrost_open);
        data[30] = encode_temperature(self.driver_vent_temp);
        data[31] = encode_temperature(self.driver_floor_temp);
        data[32] = self.speed;
        data[33] = Real::round((self.ice_cooling_temp + 48.0) * 255.0 / 191.25) as u8;
        data[35] = u8::from(self.compressor_on);
        data.to_vec()
    }

    fn into_error() -> PidError {
        PidError::AcPid
    }

    fn into_event(self) -> Pid {
        Pid::AcPid(self)
    }

    fn period() -> Option<Duration> {
        Some(Duration::from_secs(2))
    }

    fn timeout() -> Duration {
        Duration::from_millis(1500)
    }

    fn errors_timeout() -> Duration {
        Duration::from_secs(1 * 60)
    }
}
