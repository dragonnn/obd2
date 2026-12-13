use defmt::Format;
use embassy_time::Instant;
use types::{Pid, State};

use super::{
    CarChargingActionContext, CarChargingActions, CarCheckChargingActionContext, CarCheckChargingActions, CarEvent,
};
use crate::prelude::{EinkCarState, EinkEvent, Obd2Event, Obd2PidSets, TelemetryEvent};

const CAR_CLOSED_CHECK_SECONDS: u64 = 15;
const CAR_OPEN_CHECK_SECONDS: u64 = 5 * 60;
const MISSED_CHARGER_POLLS_BEFORE_RECHECK: u8 = 52;

#[derive(Debug, Clone, Format)]
pub enum ChargingEvent {
    Check(bool),
    Confirmed,
    CheckTimedOut,
}

pub struct CheckChargingContext {
    started_at: Instant,
    car_is_open: bool,
    charging_detected: bool,
}

impl Default for CheckChargingContext {
    fn default() -> Self {
        Self { started_at: Instant::MIN, car_is_open: false, charging_detected: false }
    }
}

impl CarCheckChargingActions for CarCheckChargingActionContext<'_> {
    async fn on_enter(&mut self) {
        crate::tasks::radio::keep_on(false);
        let Some(CarEvent::Charging(ChargingEvent::Check(car_is_open))) = self.triggering_event() else {
            unreachable!("CheckCharging requires a charging check request");
        };

        self.local.started_at = Instant::now();
        self.local.car_is_open = *car_is_open;
        self.local.charging_detected = false;
        info!("checking charging (car_is_open={})", self.local.car_is_open);
        self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::Charging)).await.ok();
        self.telemetry_event_sender.send(TelemetryEvent::CarState(State::CheckCharging)).await.ok();
        self.eink_event_sender.send(EinkEvent::CarState(EinkCarState::CheckCharging)).await.ok();
    }

    async fn pid(&mut self, pid: Pid) {
        match pid {
            Pid::Icu2Pid(icu2) => self.local.car_is_open = icu2.is_open(),
            Pid::OnBoardChargerPid(charger) => self.local.charging_detected = charger.charging_input_active(),
            _ => {}
        }
    }

    async fn obd2_loop_end(&mut self, set: Obd2PidSets, _all_ok: bool) {
        let charging_detected = core::mem::take(&mut self.local.charging_detected);
        if set != Obd2PidSets::Charging {
            return;
        }

        let timeout = if self.local.car_is_open { CAR_OPEN_CHECK_SECONDS } else { CAR_CLOSED_CHECK_SECONDS };
        if charging_detected {
            self.emit(CarEvent::Charging(ChargingEvent::Confirmed)).unwrap();
        } else if self.local.started_at.elapsed().as_secs() > timeout {
            self.emit(CarEvent::Charging(ChargingEvent::CheckTimedOut)).unwrap();
        }
    }
}

#[derive(Default)]
pub struct ChargingContext {
    charger_seen: bool,
    missed_charger_polls: u8,
}

impl CarChargingActions for CarChargingActionContext<'_> {
    async fn on_enter(&mut self) {
        crate::tasks::radio::keep_on(true);
        self.local.charger_seen = false;
        self.local.missed_charger_polls = 0;
        info!("charging enter");
        self.telemetry_event_sender.send(TelemetryEvent::CarState(State::Charging)).await.ok();
        self.eink_event_sender.send(EinkEvent::CarState(EinkCarState::Charging)).await.ok();
    }

    async fn pid(&mut self, pid: Pid) {
        if let Pid::OnBoardChargerPid(charger) = pid {
            self.local.charger_seen = true;
            if charger.ac_input_current == 0.0 {
                info!("charger input current is zero, checking charging");
                self.emit(CarEvent::Charging(ChargingEvent::Check(false))).unwrap();
            }
        }
    }

    async fn obd2_loop_end(&mut self, set: Obd2PidSets, _all_ok: bool) {
        let charger_seen = core::mem::take(&mut self.local.charger_seen);
        if set != Obd2PidSets::Charging || charger_seen {
            return;
        }

        self.local.missed_charger_polls += 1;
        if self.local.missed_charger_polls == MISSED_CHARGER_POLLS_BEFORE_RECHECK {
            info!("charger PID missing, checking charging");
            self.emit(CarEvent::Charging(ChargingEvent::Check(false))).unwrap();
        }
    }
}
