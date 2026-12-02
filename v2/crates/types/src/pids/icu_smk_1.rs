#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::Icu1Smk;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};
use num_traits::real::Real;

impl PidTrait for Icu1Smk {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7a0));
        unwrap!(CanFrame::new(
            can_id,
            &[0x03, 0x22, 0xd0, 0x06, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 26 {
            return Err(PidError::FrameToShort);
        }

        fn u8_to_voltage(v: u8) -> f32 {
            v as f32 * 0.08
        }

        let aux_battery_voltage_power_load = u8_to_voltage(data[7]);
        let aux_battery_voltage_signal_cpu = u8_to_voltage(data[8]);
        let ground_voltage_power = u8_to_voltage(data[9]);
        let ground_voltage_ecu = u8_to_voltage(data[10]);
        let ign1_voltage = u8_to_voltage(data[11]);
        let ign2_voltage = u8_to_voltage(data[12]);
        let acc_voltage = u8_to_voltage(data[13]);

        let engine_rpm = data[15] as u16 * 32;
        let vehicle_speed = data[16];

        let ret = Self {
            aux_battery_voltage_power_load,
            aux_battery_voltage_signal_cpu,
            ground_voltage_power,
            ground_voltage_ecu,
            ign1_voltage,
            ign2_voltage,
            acc_voltage,
            engine_rpm,
            vehicle_speed,
        };

        //info!("{:?}", ret);
        Ok(ret)
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let mut data = [
            0x62, 0xd0, 0x00, 0xfe, 0xff, 0x00, 0x00, 0x7f, 0xbc, 0x00, 0x00, 0xff, 0xb3, 0xff,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xaa, 0xaa, 0xaa, 0xaa,
        ];
        let encode_voltage = |voltage| Real::round(voltage / 0.08) as u8;
        data[7] = encode_voltage(self.aux_battery_voltage_power_load);
        data[8] = encode_voltage(self.aux_battery_voltage_signal_cpu);
        data[9] = encode_voltage(self.ground_voltage_power);
        data[10] = encode_voltage(self.ground_voltage_ecu);
        data[11] = encode_voltage(self.ign1_voltage);
        data[12] = encode_voltage(self.ign2_voltage);
        data[13] = encode_voltage(self.acc_voltage);
        data[15] = Real::round(f32::from(self.engine_rpm) / 32.0) as u8;
        data[16] = self.vehicle_speed;
        data.to_vec()
    }

    fn into_error() -> PidError {
        PidError::Icu1Smk
    }

    fn into_event(self) -> Pid {
        Pid::Icu1Smk(self)
    }

    fn period() -> Option<Duration> {
        Some(Duration::from_secs(5))
    }
}
