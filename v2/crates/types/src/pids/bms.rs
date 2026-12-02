#[allow(unused_imports)] // `Format` is only referenced through the derive in some builds
use crate::macros::*;

pub use crate::BmsPid;
use crate::{
    Pid, PidError,
    pids::{CanFrame, PidTrait},
};
use embedded_can::{Frame as _, StandardId};
use num_traits::real::Real;

impl PidTrait for BmsPid {
    fn request() -> CanFrame {
        let can_id = unwrap!(StandardId::new(0x7e4));
        unwrap!(CanFrame::new(
            can_id,
            &[0x02, 0x21, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
        ))
    }

    fn from_bytes(data: &[u8]) -> Result<Self, PidError> {
        if data.len() < 60 {
            return Err(PidError::FrameToShort);
        }
        let hv_max_temp = data[16] as i8 as f32; //14
        let hv_min_temp = data[17] as i8 as f32;

        let hv_dc_voltage = (((data[14] as u32) << 8) as f32 + data[15] as f32) / 10.0;

        let hv_soc = data[6] as f32 / 2.0;

        let hv_cell_voltage_deviation = data[22] as f32 / 50.0;

        //info!("hv_cell_voltage_deviation: {}", hv_cell_voltage_deviation);
        //0_Niro_Auxillary Battery Voltage	Aux Batt Volts	2101	ad*0.1
        let aux_dc_voltage = data[31] as f32 * 0.1;
        //info!("aux_dc_voltage: {}", aux_dc_voltage);
        //0_Niro_Battery Current	Batt Current	2101	((Signed(K)*256)+L)/10
        let hv_battery_current = (data[12] as i8 as i32 * 256 + data[13] as i32) as f32 / 10.0;
        //warn!("hv_battery_current: {}", hv_battery_current);
        //0_Niro_Minimum Cell Voltage	Min Cell V	2101	z/50
        let hv_min_cell_voltage = (data[27] as f32) / 50.0;
        //0_Niro_Maximum Cell Voltage	Max Cell V	2101	x/50
        let hv_max_cell_voltage = (data[25] as f32) / 50.0;

        let motor_electric_rpm = (data[55] as i32 * 256) as f32 + data[56] as f32;

        Ok(Self {
            hv_max_temp,
            hv_min_temp,
            hv_dc_voltage,
            hv_soc,
            hv_cell_voltage_deviation,
            hv_min_cell_voltage,
            hv_max_cell_voltage,
            hv_battery_current,
            aux_dc_voltage,
            motor_electric_rpm,
        })
    }

    fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let mut data = [
            0x61, 0x01, 0xff, 0xff, 0xff, 0xff, 0xbd, 0x12, 0xfc, 0x16, 0xf8, 0x03, 0x00, 0x04,
            0x0f, 0x7f, 0x20, 0x15, 0x15, 0x14, 0x15, 0x15, 0x17, 0x00, 0x17, 0xce, 0x02, 0xce,
            0x34, 0x00, 0xff, 0x90, 0x00, 0x01, 0xf9, 0xd0, 0x00, 0x01, 0xf9, 0x93, 0x00, 0x00,
            0xb5, 0xf8, 0x00, 0x00, 0xb1, 0x1e, 0x00, 0xc2, 0xc6, 0xea, 0x6d, 0x01, 0x8c, 0x02,
            0x01, 0x00, 0x00, 0x03, 0xe8,
        ];
        data[6] = Real::round(self.hv_soc * 2.0) as u8;
        data[12..14]
            .copy_from_slice(&(Real::round(self.hv_battery_current * 10.0) as i16).to_be_bytes());
        data[14..16]
            .copy_from_slice(&(Real::round(self.hv_dc_voltage * 10.0) as u16).to_be_bytes());
        data[16] = Real::round(self.hv_max_temp) as i8 as u8;
        data[17] = Real::round(self.hv_min_temp) as i8 as u8;
        data[22] = Real::round(self.hv_cell_voltage_deviation * 50.0) as u8;
        data[25] = Real::round(self.hv_max_cell_voltage * 50.0) as u8;
        data[27] = Real::round(self.hv_min_cell_voltage * 50.0) as u8;
        data[31] = Real::round(self.aux_dc_voltage / 0.1) as u8;
        data[55..57].copy_from_slice(&(Real::round(self.motor_electric_rpm) as u16).to_be_bytes());
        data.to_vec()
    }

    fn into_error() -> PidError {
        PidError::BmsPid
    }

    fn into_event(self) -> Pid {
        Pid::BmsPid(self)
    }
}
