use types::Pid;

use crate::tasks::{
    can::obd2::{Obd2Event, Obd2PidSets},
    lyra::state::LyraEvent,
};

impl super::CarIgnitionOffActions for super::CarActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("ignition off enter");
        self.lyra_event_sender.send(LyraEvent::PowerOff).await.ok();
        self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOff)).await.ok();
    }

    async fn pid(&mut self, pid: Pid) {
        info!("processing PID: {}", pid);
    }
}
