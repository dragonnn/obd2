impl super::Obd2StateChargingActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("obd2 charging enter");
        self.obd2.wake().await;
        self.obd2.disable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        self.obd2.clear_pid_errors();

        let mut ret = true;
        ret = self.obd2.handle_type::<types::pids::BmsPid>().await && ret;
        ret = self.obd2.handle_type::<types::pids::IceTemperaturePid>().await && ret;
        ret = self.obd2.handle_type::<types::pids::IcuPid>().await && ret;
        ret = self.obd2.handle_type::<types::pids::Icu2Pid>().await && ret;
        ret = self.obd2.handle_type::<types::pids::Icu3Pid>().await && ret;
        ret = self.obd2.handle_type::<types::pids::OnBoardChargerPid>().await && ret;
        ret = self.obd2.handle_type::<types::pids::Icu1Smk>().await && ret;

        info!("charging read result: {:?}", ret);
    }
}
