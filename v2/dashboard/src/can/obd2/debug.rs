use super::{Obd2Event, Obd2PidSets};

impl super::Obd2StateDebugActions for super::Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        if let Some(Obd2Event::SelectSet(Obd2PidSets::Debug(pid))) = self.triggering_event() {
            info!(?pid, "obd2 debug enter");
        }
        self.obd2.wake().await;
        self.obd2.disable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        if let Some(Obd2Event::SelectSet(Obd2PidSets::Debug(pid))) = self.triggering_event() {}

        let _ = self.obd2_pids_refreshed.send(());
    }
}
