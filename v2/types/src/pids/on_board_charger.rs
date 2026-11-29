use defmt::*;

pub use crate::OnBoardChargerPid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use core::time::Duration;
use embedded_can::{Frame as _, StandardId};

impl PidTrait for OnBoardChargerPid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7e5));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x21, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn parse(data: &[u8]) -> Result<Self, PidError> {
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
        let obc_temperature_a = data[19] as i8 - 100;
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
