impl super::Obd2StateIgnitionOnActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("obd2 ignition on enter");
        self.obd2.wake().await;
        self.obd2.enable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        self.poll::<types::pids::BmsPid>().await;
        self.poll::<types::pids::TransaxlePid>().await;
        self.poll::<types::pids::IceTemperaturePid>().await;
        self.poll::<types::pids::IceFuelRatePid>().await;
        self.poll::<types::pids::VehicleSpeedPid>().await;
        self.poll::<types::pids::HybridDcDcPid>().await;
        self.poll::<types::pids::IcuPid>().await;
        self.poll::<types::pids::Icu2Pid>().await;
        self.poll::<types::pids::Icu3Pid>().await;
        self.poll::<types::pids::IceEnginePid>().await;
        self.poll::<types::pids::OnBoardChargerPid>().await;
        self.poll::<types::pids::Icu1Smk>().await;
        self.poll::<types::pids::AcPid>().await;

        // Everything in this set has been requested, so whatever the UI is
        // holding is now at most one cycle old.
        self.app_context.notify_obd2_pids_refreshed();
    }
}
