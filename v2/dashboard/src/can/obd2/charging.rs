impl super::Obd2StateChargingActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("obd2 charging enter");
        self.obd2.wake().await;
        self.obd2.disable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        self.obd2.clear_pid_errors();

        self.poll::<types::pids::BmsPid>().await;
        self.poll::<types::pids::IceTemperaturePid>().await;
        self.poll::<types::pids::IcuPid>().await;
        self.poll::<types::pids::Icu2Pid>().await;
        self.poll::<types::pids::Icu3Pid>().await;
        self.poll::<types::pids::OnBoardChargerPid>().await;
        self.poll::<types::pids::Icu1Smk>().await;

        self.app_context.notify_obd2_pids_refreshed();
    }
}
