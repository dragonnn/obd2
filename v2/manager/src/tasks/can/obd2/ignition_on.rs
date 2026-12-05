use super::Obd2PidSets;

impl super::Obd2StateIgnitionOnActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("obd2 ignition on enter");
        self.obd2.wake().await;
        self.obd2.enable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        return;

        let results = [
            self.read_pid::<types::BmsPid>().await,
            self.read_pid::<types::TransaxlePid>().await,
            self.read_pid::<types::IceTemperaturePid>().await,
            self.read_pid::<types::IceFuelRatePid>().await,
            self.read_pid::<types::VehicleSpeedPid>().await,
            self.read_pid::<types::HybridDcDcPid>().await,
            self.read_pid::<types::IcuPid>().await,
            self.read_pid::<types::Icu2Pid>().await,
            self.read_pid::<types::Icu3Pid>().await,
            self.read_pid::<types::IceEnginePid>().await,
            self.read_pid::<types::OnBoardChargerPid>().await,
            self.read_pid::<types::Icu1Smk>().await,
            self.read_pid::<types::AcPid>().await,
        ];
        let all_ok = results.iter().all(|&ok| ok);
        let any_ok = results.iter().any(|&ok| ok);

        self.send_pid_set_results(Obd2PidSets::IgnitionOn, all_ok, any_ok).await;

        if !any_ok {
            error!("obd2 pid error in handle_ignition_on");
            self.obd2.reset().await;
        }
    }
}
