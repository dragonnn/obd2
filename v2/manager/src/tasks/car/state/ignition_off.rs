use embassy_time::{Duration, Instant};
use types::Pid;

use crate::tasks::{
    can::obd2::{Obd2Event, Obd2PidSets},
    lyra::state::LyraEvent,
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
            (60, "car closed")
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
    fn check_shutdown(&mut self, timeout: Duration, reason: &str) {
        // Report once per timeout window while Shutdown is a placeholder.
        if self.local.timeout_started_at.take_if(|started_at| started_at.elapsed() > timeout).is_some() {
            info!(
                "would enter Shutdown for {} min after a {} s timeout ({=str})",
                self.local.shutdown_duration.as_secs() / 60,
                timeout.as_secs(),
                reason
            );
        }
    }
}
