use chrono::Timelike;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::with_timeout;
use embedded_graphics::prelude::*;
use hsmc::{Duration, statechart};

use super::{
    status::Status,
    widgets::{BACKGROUND, Widget},
};
use crate::{
    board::eink::{DisplayRotation, Eink as BoardEink, REFRESH_TIMEOUT},
    tasks::{dashboard::state::DashboardState, radio::RadioState, telemetry::TemperatureControl},
};

const IDLE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum EinkCarState {
    AwaitIgnition,
    IgnitionOn,
    IgnitionOff,
    Charging,
    CheckCharging,
    Shutdown,
}

#[derive(Debug, Clone, Copy)]
pub enum EinkEvent {
    CarState(EinkCarState),
    DashboardState(DashboardState),
    RadioState(RadioState),
    Updated,
}

pub struct EinkContext {
    eink: BoardEink,
    temperature: TemperatureControl,
    status: Status,
}

statechart! {
    Eink {
        context: EinkContext;
        events: EinkEvent;
        default(Init);

        on(CarState(_)) => update_row;
        on(DashboardState(_)) => update_row;
        on(RadioState(_)) => update_row;

        on(Updated) => Idle;

        state Init {
            entry: clear_display;
            default(Idle);
        }

        state Sleep {
            entry: on_enter;
            exit: on_wake;
        }

        state Idle {
            on(after IDLE_TIMEOUT) => Sleep;
        }
    }
}

impl EinkInitActions for EinkActionContext<'_> {
    async fn clear_display(&mut self) {
        info!("eink startup clear");
        self.eink.clear(BACKGROUND).unwrap();
        let result = with_timeout(REFRESH_TIMEOUT, async {
            self.eink.init().await?;
            self.eink.flush_full().await
        })
        .await;

        match result {
            Ok(Ok(())) => trace!("eink startup clear complete"),
            Ok(Err(error)) => warn!("eink startup clear failed: {}", error),
            Err(_) => warn!("eink startup clear timed out"),
        }
        self.update_readings().await;
    }
}

impl EinkContext {
    async fn update_readings(&mut self) {
        let time = crate::rtc::get_rtc_time_local();
        let temperature = match self.temperature.get() {
            Some(celsius) => heapless::format!(12; "{celsius:.1} °C").unwrap(),
            None => heapless::String::try_from("--.- °C").unwrap(),
        };
        self.status.set_readings(&temperature, time.hour(), time.minute(), time.second());
        if let Err(error) = self.status.readings.draw(&mut self.eink).await {
            warn!("eink footer update failed: {}", error);
        }
    }
}

impl EinkSleepActions for EinkActionContext<'_> {
    async fn on_enter(&mut self) {
        self.update_readings().await;
        if let Err(error) = self.eink.power_off().await {
            warn!("eink analog shutdown failed: {}", error);
        }
        info!("eink powered off, RST low");
    }

    async fn on_wake(&mut self) {
        self.update_readings().await;
    }
}

impl EinkActions for EinkActionContext<'_> {
    async fn update_row(&mut self) {
        let event = *self.triggering_event().expect("update_row requires a state event");
        let ctx: &mut EinkContext = self;
        let (widget, label) = match event {
            EinkEvent::CarState(state) => (&mut ctx.status.car, heapless::format!(64; "Car: {state}").unwrap()),
            EinkEvent::DashboardState(state) => {
                let name = match state {
                    DashboardState::AwaitPowerRequest => "WaitReq",
                    DashboardState::PowerOff => "Off",
                    DashboardState::CutPower => "Off-Cut",
                    DashboardState::MinimumOffTime => "Off-MinTime",
                    DashboardState::ReadyToPowerOn => "Off-RTPon",
                    DashboardState::PowerOn => "On",
                    DashboardState::Starting => "On-Boot",
                    DashboardState::Online => "Online",
                    DashboardState::Retry => "On-Retry",
                    DashboardState::Stopping => "Stop",
                    DashboardState::AwaitShutdownAck => "Stop-WaitAck",
                    DashboardState::PingUntilSilent => "Stop-Ping",
                    DashboardState::WaitBeforePowerOff => "Stop-Delay",
                };
                (&mut ctx.status.dashboard, heapless::format!(64; "Dash: {name}").unwrap())
            }
            EinkEvent::RadioState(state) => {
                let name = match state {
                    RadioState::Searching => "Search",
                    RadioState::WaitingForRetry => "WFR",
                    RadioState::Synced => "OK",
                };
                (&mut ctx.status.radio, heapless::format!(64; "Sync: {name}").unwrap())
            }
            EinkEvent::Updated => unreachable!(),
        };
        widget.set_text(&label).unwrap();
        match widget.draw(&mut ctx.eink).await {
            Ok(false) => return, // Leave Sleep or the current idle deadline untouched.
            Ok(true) => trace!("eink updated {}", label.as_str()),
            Err(error) => warn!("eink update failed: {}", error),
        }
        self.emit(EinkEvent::Updated).unwrap();
    }
}

pub const QN: usize = 8;

pub static EVENT_CHAN: Channel<CriticalSectionRawMutex, EinkEvent, QN> = Channel::new();

pub fn sender() -> EinkSender {
    EinkSender::from_channel(&EVENT_CHAN)
}

#[embassy_executor::task]
pub async fn run(mut eink: BoardEink) {
    info!("state task");
    eink.set_rotation(DisplayRotation::Rotate90);
    let status = Status::new(eink.size());
    let ctx = EinkContext { eink, temperature: TemperatureControl::new(), status };
    let mut machine = Eink::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
