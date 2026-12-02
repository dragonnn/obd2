#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::OnBoardChargerPid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};
use num_traits::real::Real;

impl PidTrait for OnBoardChargerPid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7e5));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x21, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 54 {
            return Err(PidError::FrameToShort);
        }

        let ac_input_voltage_instant = data[6] as f32 * 2.56 + data[7] as f32 / 100.0;
        let ac_input_voltage_rms = data[8] as f32 * 2.56 + data[9] as f32 / 100.0;
        let pfc_output_voltage = data[10] as f32 * 25.6 + data[11] as f32 / 10.0;
        let obc_output_voltage = data[12] as f32 * 25.6 + data[13] as f32 / 10.0;
        let ac_input_current = data[14] as f32 * 2.56 + data[15] as f32 / 100.0;
        let obc_output_current = data[16] as f32 * 2.56 + data[17] as f32 / 100.0;
        let ac_input_frequency = data[18];
        let obc_temperature_a = data[19].wrapping_sub(100) as i8;
        let cp_voltage = data[21] as f32 * 2.56 + data[22] as f32 / 100.0;
        let cp_duty = data[23] as f32 * 25.6 + data[24] as f32 / 10.0;
        let cp_frequency = data[25] as f32 * 25.6 + data[26] as f32 / 10.0;
        let pd_voltage = data[27] as f32 * 2.56 + data[28] as f32 / 100.0;
        let interlock_voltage = data[29] as f32 * 2.56 + data[30] as f32 / 100.0;
        let aux_dc_voltage = data[31] as f32 * 2.56 + data[32] as f32 / 100.0;
        let ig3_voltage = data[33] as f32 * 2.56 + data[34] as f32 / 100.0;
        let pfc1_current_sensor_offset = data[51] as f32 - data[36] as f32 / 100.0;

        let ret = Self {
            ac_input_voltage_instant,
            ac_input_voltage_rms,
            pfc_output_voltage,
            obc_output_voltage,
            ac_input_current,
            obc_output_current,
            ac_input_frequency,
            obc_temperature_a,
            cp_voltage,
            cp_duty,
            cp_frequency,
            pd_voltage,
            interlock_voltage,
            aux_dc_voltage,
            ig3_voltage,
            pfc1_current_sensor_offset,
        };
        //info!("{:?}", ret);
        Ok(ret)
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let mut data = [
            0x61, 0x01, 0xff, 0x7f, 0xf6, 0xe0, 0x00, 0xff, 0x00, 0x7f, 0x00, 0x7f, 0x00, 0x00,
            0x0f, 0x00, 0x00, 0xff, 0x50, 0x7f, 0x00, 0xff, 0x00, 0x00, 0x7f, 0x00, 0x7f, 0x00,
            0xff, 0x00, 0xff, 0x00, 0xff, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0x0f, 0xff, 0x00,
            0xff, 0x00, 0x00, 0x00, 0x00, 0x06, 0xff, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00,
        ];
        for (start, value, scale) in [
            (6, self.ac_input_voltage_instant, 100.0),
            (8, self.ac_input_voltage_rms, 100.0),
            (10, self.pfc_output_voltage, 10.0),
            (12, self.obc_output_voltage, 10.0),
            (14, self.ac_input_current, 100.0),
            (16, self.obc_output_current, 100.0),
            (21, self.cp_voltage, 100.0),
            (23, self.cp_duty, 10.0),
            (25, self.cp_frequency, 10.0),
            (27, self.pd_voltage, 100.0),
            (29, self.interlock_voltage, 100.0),
            (31, self.aux_dc_voltage, 100.0),
            (33, self.ig3_voltage, 100.0),
        ] {
            let raw = Real::round(value * scale) as u16;
            data[start..start + 2].copy_from_slice(&raw.to_be_bytes());
        }
        data[18] = self.ac_input_frequency;
        data[19] = (self.obc_temperature_a as u8).wrapping_add(100);

        // Use the largest whole byte that leaves a difference of 0 to 255 hundredths.
        let offset =
            (Real::round(self.pfc1_current_sensor_offset * 100.0) as i16).clamp(-255, 25_500);
        let whole = ((offset + 255) / 100).min(255);
        data[36] = (whole * 100 - offset) as u8;
        data[51] = whole as u8;
        data.to_vec()
    }

    fn into_error() -> PidError {
        PidError::OnBoardChargerPid
    }

    fn into_event(self) -> Pid {
        Pid::OnBoardChargerPid(self)
    }

    fn period() -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
}
