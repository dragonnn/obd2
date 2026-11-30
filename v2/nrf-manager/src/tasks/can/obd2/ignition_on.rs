impl super::Obd2StateIgnitionOnActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.wake().await;
        self.obd2.enable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        let mut all_ok = true;
        let mut any_ok = false;

        let ret = self.obd2.handle_types::<types::BmsPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::TransaxlePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::IceTemperaturePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::IceFuelRatePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::VehicleSpeedPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::HybridDcDcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::IcuPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::Icu2Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::Icu3Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::IceEnginePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::OnBoardChargerPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::Icu1Smk>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::AcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        if !any_ok {
            error!("obd2 pid error in handle_ignition_on");
            self.obd2.reset().await;
        }
    }
}
