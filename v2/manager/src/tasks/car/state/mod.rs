use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::Instant;
use hsmc::statechart;
use types::{GnssFix, Modem, Obd2Frame, Pid, State};

use crate::prelude::*;

mod charging;
mod ignition_off;
mod shutdown;

use charging::ChargingEvent;
use shutdown::ShutdownEvent;

#[derive(Debug, Clone, Format)]
pub enum CarEvent {
    Radio(RadioEvent),
    IgnitionOn,
    IgnitionOff,
    Obd2Pid(Pid),
    Obd2PidSetResultAll(Obd2PidSets, bool),
    Obd2PidSetResultAny(Obd2PidSets, bool),
    Charging(ChargingEvent),
    Shutdown(ShutdownEvent),
}

pub struct CarContext {
    dashboard_event_sender: DashboardSender,
    dashboard_obd2_request_sender: DashboardObd2RequestSender,
    eink_event_sender: EinkSender,
    obd2_event_sender: Obd2Sender,
    telemetry_event_sender: TelemetrySender,
    radio_event_receiver: RadioReceiver,
    last_ignition_on: Option<Instant>,
}

statechart! {
    Car {
        context: CarContext;
        events: CarEvent;
        default(AwaitIgnition);
        during: receive_radio_event(radio_event_receiver);
        on(Radio(RadioEvent::Modem(Modem::GnssFix(fix: GnssFix)))) => update_rtc_time;
        on(Radio(RadioEvent::Obd2Frame(frame: Obd2Frame))) => request_locally;

        state AwaitIgnition {
            on(IgnitionOff) => IgnitionOff;
            on(IgnitionOn) => IgnitionOn;
        }

        state IgnitionOff {
            local: ignition_off::IgnitionOffContext;
            entry: on_enter;
            on(IgnitionOn) => IgnitionOn;
            on(Obd2Pid(pid: Pid)) => pid;
            on(Obd2PidSetResultAll(set: Obd2PidSets, all_ok: bool)) => obd2_loop_end;
            on(every ignition_off::FALLBACK_CHECK_INTERVAL) => check_fallback_timeout;
            on(Charging(ChargingEvent::Check(_))) => CheckCharging;
            on(Shutdown(ShutdownEvent::Requested(_))) => Shutdown;
        }

        state IgnitionOn {
            entry: on_enter;
            exit: on_exit;
            on(Radio(RadioEvent::Obd2Frame(frame: Obd2Frame))) => request_on_dashboard;
            on(IgnitionOff) => IgnitionOff;
        }

        state CheckCharging {
            local: charging::CheckChargingContext;
            entry: on_enter;
            on(Obd2Pid(pid: Pid)) => pid;
            on(Obd2PidSetResultAll(set: Obd2PidSets, all_ok: bool)) => obd2_loop_end;
            on(Charging(ChargingEvent::Confirmed)) => Charging;
            on(Charging(ChargingEvent::CheckTimedOut)) => IgnitionOff;
            on(IgnitionOn) => IgnitionOn;
        }

        state Charging {
            local: charging::ChargingContext;
            entry: on_enter;
            on(Obd2Pid(pid: Pid)) => pid;
            on(Obd2PidSetResultAll(set: Obd2PidSets, all_ok: bool)) => obd2_loop_end;
            on(Charging(ChargingEvent::Check(_))) => CheckCharging;
            on(IgnitionOn) => IgnitionOn;
        }

        state Shutdown {
            local: shutdown::ShutdownContext;
            entry: on_enter;
            during: local.wait_for_deadline();
            on(Shutdown(ShutdownEvent::Elapsed)) => IgnitionOff;
            on(IgnitionOn) => IgnitionOn;
        }
    }
}

async fn receive_radio_event(rx: &mut RadioReceiver) -> CarEvent {
    let frame = rx.next_message_pure().await;
    info!("Car state radio RX {:?}", frame);
    CarEvent::Radio(frame)
}

impl CarActions for CarActionContext<'_> {
    async fn request_locally(&mut self, frame: Obd2Frame) {
        // CAN polling sends events back to this machine. Never wait on a full queue here.
        if self.obd2_event_sender.try_send(Obd2Event::Custom(frame)).is_err() {
            warn!("Manager OBD2 request queue full");
        }
    }

    async fn update_rtc_time(&mut self, fix: GnssFix) {
        crate::rtc::set_rtc_time_utc(&fix);
    }
}

impl CarIgnitionOnActions for CarActionContext<'_> {
    async fn request_on_dashboard(&mut self, frame: Obd2Frame) {
        if self.dashboard_obd2_request_sender.try_send(frame).is_err() {
            warn!("Dashboard OBD2 request queue full");
        }
    }

    async fn on_enter(&mut self) {
        crate::tasks::radio::keep_on(true);
        info!("ignition on enter");
        self.dashboard_event_sender.send(DashboardEvent::PowerOn).await.ok();
        self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOn)).await.ok();
        self.telemetry_event_sender.send(TelemetryEvent::CarState(State::IgnitionOn)).await.ok();
        self.eink_event_sender.send(EinkEvent::CarState(EinkCarState::IgnitionOn)).await.ok();
    }

    async fn on_exit(&mut self) {
        self.dashboard_obd2_request_sender.clear();
        self.last_ignition_on = Some(Instant::now());
    }
}

pub const QN: usize = 8;

pub static EVENT_CHAN: Channel<CriticalSectionRawMutex, CarEvent, QN> = Channel::new();

pub fn sender() -> CarSender {
    CarSender::from_channel(&EVENT_CHAN)
}

#[embassy_executor::task]
pub async fn run() {
    info!("state task");
    let ctx = CarContext {
        dashboard_event_sender: dashboard_event_sender(),
        dashboard_obd2_request_sender: dashboard_obd2_request_sender(),
        eink_event_sender: eink_event_sender(),
        obd2_event_sender: obd2_event_sender(),
        telemetry_event_sender: telemetry_event_sender(),
        radio_event_receiver: radio_event_receiver(),
        last_ignition_on: None,
    };
    let mut machine = Car::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
