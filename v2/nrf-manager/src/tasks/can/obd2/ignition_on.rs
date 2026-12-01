impl super::Obd2StateIgnitionOnActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("obd2 ignition on enter");
        self.obd2.wake().await;
        self.obd2.enable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        return;
        let mut all_ok = true;
        let mut any_ok = false;

        let ret = self.obd2.handle_type::<types::BmsPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::TransaxlePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::IceTemperaturePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::IceFuelRatePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::VehicleSpeedPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::HybridDcDcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::IcuPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::Icu2Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::Icu3Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::IceEnginePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::OnBoardChargerPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::Icu1Smk>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::AcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        if !any_ok {
            error!("obd2 pid error in handle_ignition_on");
            self.obd2.reset().await;
        }
    }
}
