mod ac;
mod bms;
mod frame;
mod hybrid_dc_dc;
mod ice_engine;
mod ice_fuel_rate;
mod ice_temperature;
mod icu;
mod icu2;
mod icu3;
mod icu_smk_1;
mod on_board_charger;
mod transaxle;
mod vehicle_speed;

use core::time::Duration;

pub use ac::AcPid;
pub use bms::BmsPid;
pub use frame::CanFrame;
pub use hybrid_dc_dc::HybridDcDcPid;
pub use ice_engine::IceEnginePid;
pub use ice_fuel_rate::IceFuelRatePid;
pub use ice_temperature::IceTemperaturePid;
pub use icu::IcuPid;
pub use icu2::Icu2Pid;
pub use icu3::Icu3Pid;
pub use icu_smk_1::Icu1Smk;
pub use on_board_charger::OnBoardChargerPid;
pub use transaxle::TransaxlePid;
pub use vehicle_speed::VehicleSpeedPid;

use crate::{Pid, PidError};

pub trait PidTrait {
    fn request() -> CanFrame;
    fn from_bytes(data: &[u8]) -> Result<Self, PidError>
    where
        Self: Sized;

    /// Encodes a response in the layout that [`Self::from_bytes`] accepts.
    ///
    /// Values are rounded to the response's resolution. Bytes without a
    /// corresponding field use fixed response defaults.
    fn to_bytes(&self) -> alloc::vec::Vec<u8>;

    fn into_event(self) -> Pid;
    fn into_error() -> PidError;
    fn period() -> Option<Duration> {
        None
    }
    fn timeout() -> Duration {
        Duration::from_millis(350)
    }
    fn errors_timeout() -> Duration {
        Duration::from_secs(5 * 60)
    }
}
