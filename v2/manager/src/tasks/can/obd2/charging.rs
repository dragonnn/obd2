use super::Obd2PidSets;

impl super::Obd2StateChargingActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("obd2 charging enter");
        self.obd2.wake().await;
        self.obd2.disable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        self.obd2.clear_pid_errors();

        let results = [
            self.read_pid::<types::BmsPid>().await,
            self.read_pid::<types::IceTemperaturePid>().await,
            self.read_pid::<types::IcuPid>().await,
            self.read_pid::<types::Icu2Pid>().await,
            self.read_pid::<types::Icu3Pid>().await,
            self.read_pid::<types::OnBoardChargerPid>().await,
            self.read_pid::<types::Icu1Smk>().await,
        ];
        let all_ok = results.iter().all(|&ok| ok);
        let any_ok = results.iter().any(|&ok| ok);

        self.send_pid_set_results(Obd2PidSets::Charging, all_ok, any_ok).await;
        if !all_ok {
            error!("charging read result: {:?}", all_ok);
        }
    }
}
