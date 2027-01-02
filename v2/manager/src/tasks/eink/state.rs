use chrono::Timelike;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::with_timeout;
use embedded_graphics::prelude::*;
use hsmc::{Duration, statechart};
use types::{Pid, PidKind};

use super::{
    debug::DebugMonitor,
    status::Status,
    widgets::{BACKGROUND, Panel, Widget},
};
use crate::{
    board::eink::{DisplayRotation, Eink as BoardEink, PartialUpdateError, REFRESH_TIMEOUT},
    prelude::{Obd2RefreshReceiver, subscribe_to_obd2_refreshes},
    tasks::{
        dashboard::state::DashboardState,
        radio::RadioState,
        telemetry::{TemperatureControl, get_pid},
    },
};

const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const CHARGING_INTERVAL: Duration = Duration::from_secs(2);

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
    RefreshView,
    Updated,
}

pub struct EinkContext {
    eink: BoardEink,
    temperature: TemperatureControl,
    status: Status,
    debug: DebugMonitor,
    car_state: EinkCarState,
    panel: Panel,
    refreshes: Obd2RefreshReceiver,
}

statechart! {
    Eink {
        context: EinkContext;
        events: EinkEvent;
        default(Init);

        during: wait_for_refresh(refreshes, car_state);
        on(RefreshView) => update_view;
        on(CarState(EinkCarState::Charging)) => update_row, Charging;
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

        state Charging {
            on(every CHARGING_INTERVAL) => tick;
        }
    }
}

async fn wait_for_refresh(refreshes: &mut Obd2RefreshReceiver, car_state: &mut EinkCarState) -> EinkEvent {
    // Charging samples the latest PIDs on its own timer, independent of the CAN polling rate.
    if matches!(car_state, EinkCarState::AwaitIgnition | EinkCarState::Shutdown | EinkCarState::Charging) {
        return core::future::pending().await;
    }
    refreshes.changed().await;
    EinkEvent::RefreshView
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
    async fn draw_view(&mut self) -> Result<bool, PartialUpdateError> {
        if self.car_state == EinkCarState::Charging {
            let battery = get_pid(PidKind::BmsPid).await;
            let charger = get_pid(PidKind::OnBoardChargerPid).await;
            self.panel.set_charge(
                match &battery {
                    Some((Pid::BmsPid(b), _)) => Some(b),
                    _ => None,
                },
                match &charger {
                    Some((Pid::OnBoardChargerPid(c), _)) => Some(c),
                    _ => None,
                },
            );
        } else if self.car_state != EinkCarState::AwaitIgnition
            && let Some((Pid::Icu2Pid(pid), _)) = get_pid(PidKind::Icu2Pid).await
        {
            self.panel.set_car(Some(&pid));
        } else {
            self.panel.set_car(None);
        }
        self.panel.draw(&mut self.eink).await
    }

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
        self.status.debug.set_text(self.debug.label()).unwrap();
        if let Err(error) = self.status.debug.draw(&mut self.eink).await {
            warn!("eink debug label update failed: {}", error);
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

impl EinkChargingActions for EinkActionContext<'_> {
    async fn tick(&mut self) {
        self.update_readings().await;
        self.emit(EinkEvent::RefreshView).unwrap();
    }
}

impl EinkActions for EinkActionContext<'_> {
    async fn update_view(&mut self) {
        match self.draw_view().await {
            Ok(false) => return,
            Ok(true) => {}
            Err(error) => warn!("eink view update failed: {}", error),
        }
        if self.car_state != EinkCarState::Charging {
            self.emit(EinkEvent::Updated).unwrap();
        }
    }

    async fn update_row(&mut self) {
        let event = *self.triggering_event().expect("update_row requires a state event");
        if let EinkEvent::CarState(state) = event {
            self.car_state = state;
            self.emit(EinkEvent::RefreshView).unwrap();
        }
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
            EinkEvent::Updated | EinkEvent::RefreshView => unreachable!(),
        };
        widget.set_text(&label).unwrap();
        match widget.draw(&mut ctx.eink).await {
            Ok(false) => return, // Leave Sleep or the current idle deadline untouched.
            Ok(true) => trace!("eink updated {}", label.as_str()),
            Err(error) => warn!("eink update failed: {}", error),
        }
        if self.car_state != EinkCarState::Charging {
            self.emit(EinkEvent::Updated).unwrap();
        }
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
    let ctx = EinkContext {
        eink,
        temperature: TemperatureControl::new(),
        status,
        debug: DebugMonitor::default(),
        car_state: EinkCarState::AwaitIgnition,
        panel: Panel::new(0, 0),
        refreshes: subscribe_to_obd2_refreshes(),
    };
    let mut machine = Eink::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
