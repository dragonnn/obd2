impl super::Obd2StateIgnitionOnActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("obd2 ignition on enter");
        self.obd2.wake().await;
        self.obd2.enable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        // Upstream nrf-manager starts this body with a bare `return;` that
        // disables polling; enabled here on purpose for the dashboard.
        let mut all_ok = true;
        let mut any_ok = false;

        let ret = self.obd2.handle_type::<types::pids::BmsPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::TransaxlePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::IceTemperaturePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::IceFuelRatePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::VehicleSpeedPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::HybridDcDcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::IcuPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::Icu2Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::Icu3Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::IceEnginePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::OnBoardChargerPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::Icu1Smk>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_type::<types::pids::AcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        // `all_ok` is kept from upstream for symmetry; only `any_ok` drives the
        // bus reset there.
        let _ = all_ok;
        if !any_ok {
            error!("obd2 pid error in handle_ignition_on");
            self.obd2.reset().await;
        }
    }
}
