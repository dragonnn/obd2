use crate::board::Can;

pub struct Obd2 {
    can: Can,
}

impl Obd2 {
    pub fn new(can: Can) -> Self {
        Self { can }
    }

    pub fn enable_obd2_pid_periods(&mut self) {
        todo!()
    }

    pub fn disable_obd2_pid_periods(&mut self) {
        todo!()
    }

    pub fn clear_pid_errors(&mut self) {
        todo!()
    }

    pub async fn handle_types<P: types::pids::PidTrait>(&mut self) -> bool {
        todo!()
    }

    pub async fn reset(&mut self) {
        todo!()
    }
}

#[derive(Format, Clone, Copy, PartialEq, Eq)]
pub enum Obd2PidSets {
    IgnitionOn,
    IgnitionOff,
    Charging,
    None,
}

impl Obd2PidSets {
    pub async fn handle(&self, obd2: &mut Obd2) -> bool {
        match self {
            Self::IgnitionOn => Self::handle_ignition_on(obd2).await,
            Self::IgnitionOff => Self::handle_ignition_off(obd2).await,
            Self::Charging => Self::handle_charging(obd2).await,

            Self::None => false,
        }
    }

    async fn handle_ignition_on(obd2: &mut Obd2) -> bool {
        let mut all_ok = true;
        let mut any_ok = false;

        obd2.enable_obd2_pid_periods();

        let ret = obd2.handle_types::<types::BmsPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::TransaxlePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::IceTemperaturePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::IceFuelRatePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::VehicleSpeedPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::HybridDcDcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::IcuPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::Icu2Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::Icu3Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::IceEnginePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::OnBoardChargerPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::Icu1Smk>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = obd2.handle_types::<types::AcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        if !any_ok {
            error!("obd2 pid error in handle_ignition_on");
            obd2.reset().await;
        }

        all_ok
    }

    async fn handle_charging(obd2: &mut Obd2) -> bool {
        let mut ret = true;
        obd2.disable_obd2_pid_periods();
        obd2.clear_pid_errors();

        ret = obd2.handle_types::<types::BmsPid>().await && ret;
        ret = obd2.handle_types::<types::IceTemperaturePid>().await && ret;
        ret = obd2.handle_types::<types::IcuPid>().await && ret;
        ret = obd2.handle_types::<types::Icu2Pid>().await && ret;
        ret = obd2.handle_types::<types::Icu3Pid>().await && ret;
        ret = obd2.handle_types::<types::OnBoardChargerPid>().await && ret;
        ret = obd2.handle_types::<types::Icu1Smk>().await && ret;

        ret
    }

    async fn handle_ignition_off(obd2: &mut Obd2) -> bool {
        let mut ret = true;
        obd2.disable_obd2_pid_periods();
        obd2.clear_pid_errors();
        ret = obd2.handle_types::<types::IcuPid>().await && ret;
        ret = obd2.handle_types::<types::Icu2Pid>().await && ret;
        ret = obd2.handle_types::<types::Icu3Pid>().await && ret;
        ret = obd2.handle_types::<types::Icu1Smk>().await && ret;
        //ignore obc charger error in ignition off
        obd2.handle_types::<types::OnBoardChargerPid>().await;
        ret
    }

    pub async fn loop_delay(&self) {
        let delay = match self {
            Self::Charging => embassy_time::Duration::from_secs(1),
            Self::IgnitionOff => embassy_time::Duration::from_secs(1),
            Self::IgnitionOn | Self::None => embassy_time::Duration::from_millis(110),
        };
        embassy_time::Timer::after(delay).await;
    }
}

#[embassy_executor::task]
pub async fn run(mut obd2: Can) {
    info!("obd2 task");
    if let Err(err) = obd2.sleep().await {
        error!("can obd2 sleep failed")
    }
}
