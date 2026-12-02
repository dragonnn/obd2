impl super::Obd2StateIgnitionOffActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("obd2 ignition off enter");
        self.obd2.wake().await;
        self.obd2.disable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        self.obd2.clear_pid_errors();

        let mut ret = true;
        ret = self.obd2.handle_type::<types::IcuPid>().await && ret;
        ret = self.obd2.handle_type::<types::Icu2Pid>().await && ret;
        ret = self.obd2.handle_type::<types::Icu3Pid>().await && ret;
        ret = self.obd2.handle_type::<types::Icu1Smk>().await && ret;
        //ignore obc charger error in ignition off
        self.obd2.handle_type::<types::OnBoardChargerPid>().await;

        info!("ignition off result: {:?}", ret);
    }
}
