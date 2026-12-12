use embassy_time::{Duration, Instant};
use types::{Pid, State, TxFrame};

use super::{
    CarEvent,
    charging::ChargingEvent,
    shutdown::{ShutdownEvent, ShutdownRequest},
};
use crate::tasks::{
    can::obd2::{Obd2Event, Obd2PidSets},
    dashboard::state::DashboardEvent,
    eink::state::{EinkCarState, EinkEvent},
};

pub(super) const FALLBACK_CHECK_INTERVAL: hsmc::Duration = hsmc::Duration::from_secs(5);
const FALLBACK_TIMEOUT: Duration = Duration::from_secs(2 * 60);

#[derive(Default)]
pub struct IgnitionOffContext {
    car_is_open: bool,
    timeout_started_at: Option<Instant>,
    last_obd2_loop_at: Option<Instant>,
    shutdown_duration: Duration,
}

impl super::CarIgnitionOffActions for super::CarIgnitionOffActionContext<'_> {
    async fn on_enter(&mut self) {
        crate::tasks::radio::keep_on(false);
        let now = Instant::now();
        let last_ignition_on = *self.last_ignition_on.get_or_insert(now);
        let minutes_since_ignition = (now - last_ignition_on).as_secs() / 60;
        let shutdown_minutes = match minutes_since_ignition {
            0..=20 => 5,
            21..=40 => 15,
            41..=70 => 30,
            _ => 60,
        };

        self.local.car_is_open = false;
        self.local.timeout_started_at = Some(now);
        self.local.last_obd2_loop_at = None;
        self.local.shutdown_duration = Duration::from_secs(shutdown_minutes * 60);

        info!("ignition off enter");
        self.dashboard_event_sender.send(DashboardEvent::PowerOff).await.ok();
        self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOff)).await.ok();
        self.radio_event_sender.try_send(TxFrame::State(State::IgnitionOff)).ok();
        self.eink_event_sender.send(EinkEvent::CarState(EinkCarState::IgnitionOff)).await.ok();
    }

    async fn pid(&mut self, pid: Pid) {
        let check_charging = match pid {
            Pid::Icu2Pid(icu2) => {
                self.local.car_is_open = icu2.is_open();
                false
            }
            Pid::Icu3Pid(icu3) => icu3.on_board_charger_wakeup_output,
            Pid::OnBoardChargerPid(charger) => charger.charging_input_active(),
            _ => false,
        };
        if check_charging {
            let car_is_open = self.local.car_is_open;
            self.emit(CarEvent::Charging(ChargingEvent::Check(car_is_open))).unwrap();
        }
    }

    async fn obd2_loop_end(&mut self, set: Obd2PidSets, all_ok: bool) {
        self.local.last_obd2_loop_at = Some(Instant::now());
        if set != Obd2PidSets::IgnitionOff {
            self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOff)).await.ok();
        }

        let (seconds, reason) = if !all_ok {
            (2 * 60, "incomplete OBD2 loop")
        } else if self.local.car_is_open {
            (2 * 60, "car open")
        } else {
            (10, "car closed")
        };
        self.check_shutdown(Duration::from_secs(seconds), reason);
    }

    async fn check_fallback_timeout(&mut self) {
        if self
            .local
            .last_obd2_loop_at
            .is_none_or(|last| hsmc::Duration::from(last.elapsed()) >= FALLBACK_CHECK_INTERVAL)
        {
            self.check_shutdown(FALLBACK_TIMEOUT, "no recent OBD2 loop result");
        }
    }
}

impl super::CarIgnitionOffActionContext<'_> {
    fn check_shutdown(&mut self, timeout: Duration, reason: &'static str) {
        if self.local.timeout_started_at.take_if(|started_at| started_at.elapsed() > timeout).is_some() {
            let duration = self.local.shutdown_duration;
            let request = ShutdownRequest { duration, timeout, reason };
            self.emit(CarEvent::Shutdown(ShutdownEvent::Requested(request))).unwrap();
        }
    }
}
