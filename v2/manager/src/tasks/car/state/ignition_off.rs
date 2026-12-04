use types::Pid;

use crate::tasks::{
    can::obd2::{Obd2Event, Obd2PidSets},
    lyra::state::LyraEvent,
};

#[derive(Default)]
pub struct IgnitionOffContext {
    car_is_open: bool,
}

impl super::CarIgnitionOffActions for super::CarIgnitionOffActionContext<'_> {
    async fn on_enter(&mut self) {
        self.local.car_is_open = false;
        info!("ignition off enter");
        self.lyra_event_sender.send(LyraEvent::PowerOff).await.ok();
        self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOff)).await.ok();
    }

    async fn pid(&mut self, pid: Pid) {
        match pid {
            Pid::Icu2Pid(icu2) => self.local.car_is_open = icu2.is_open(),
            Pid::Icu3Pid(icu3) if icu3.on_board_charger_wakeup_output => {
                info!("would enter CheckCharging on ICU3 charger wakeup (car_is_open={})", self.local.car_is_open);
            }
            Pid::OnBoardChargerPid(obc) if obc.ac_input_current > 0.5 && obc.ac_input_voltage_rms > 20.0 => {
                info!(
                    "would enter CheckCharging on charger input ({} A, {} V RMS, car_is_open={})",
                    obc.ac_input_current, obc.ac_input_voltage_rms, self.local.car_is_open
                );
            }
            _ => {}
        }
    }
}
