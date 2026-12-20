use chrono::Timelike;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::with_timeout;
use embedded_graphics::{
    prelude::*,
    text::{Alignment, Baseline, LineHeight, TextStyleBuilder},
};
use hsmc::{Duration, statechart};
use profont::PROFONT_9_POINT;

use super::widgets::{BACKGROUND, Text, Widget};
use crate::{
    board::eink::{DisplayRotation, Eink as BoardEink, REFRESH_TIMEOUT},
    tasks::{dashboard::state::DashboardState, radio::RadioState, telemetry::TemperatureControl},
};

const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const STATUS_MARGIN: i32 = 6;
const STATUS_ROW_HEIGHT: u32 = PROFONT_9_POINT.character_size.height.next_multiple_of(8);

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
    car: Text,
    dashboard: Text,
    radio: Text,
    footer: Text<24>,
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
    }
}

impl EinkSleepActions for EinkActionContext<'_> {
    async fn on_enter(&mut self) {
        let time = crate::rtc::get_rtc_time_local();
        let temperature = match self.temperature.get() {
            Some(celsius) => heapless::format!(12; "{celsius:.1} °C").unwrap(),
            None => heapless::String::try_from("--.- °C").unwrap(),
        };
        let footer =
            heapless::format!(24; "{temperature}\n{:02}:{:02}:{:02}", time.hour(), time.minute(), time.second())
                .unwrap();
        let ctx: &mut EinkContext = self;
        ctx.footer.set_text(&footer).unwrap();
        if let Err(error) = ctx.footer.draw(&mut ctx.eink).await {
            warn!("eink footer update failed: {}", error);
        }

        if let Err(error) = self.eink.power_off().await {
            warn!("eink analog shutdown failed: {}", error);
        }
        info!("eink powered off, RST low");
    }
}

impl EinkActions for EinkActionContext<'_> {
    async fn update_row(&mut self) {
        let event = *self.triggering_event().expect("update_row requires a state event");
        let ctx: &mut EinkContext = self;
        let (widget, label) = match event {
            EinkEvent::CarState(state) => (&mut ctx.car, heapless::format!(64; "Car: {state}").unwrap()),
            EinkEvent::DashboardState(state) => {
                let parent = match state {
                    DashboardState::CutPower | DashboardState::MinimumOffTime | DashboardState::ReadyToPowerOn => {
                        "PowerOff-"
                    }
                    DashboardState::Starting | DashboardState::Online | DashboardState::Retry => "PowerOn-",
                    DashboardState::AwaitShutdownAck
                    | DashboardState::PingUntilSilent
                    | DashboardState::WaitBeforePowerOff => "Stopping-",
                    _ => "",
                };
                (&mut ctx.dashboard, heapless::format!(64; "Dashboard: {parent}{state:?}").unwrap())
            }
            EinkEvent::RadioState(state) => (&mut ctx.radio, heapless::format!(64; "Sync: {state}").unwrap()),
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
    let right = eink.size().width as i32 - STATUS_MARGIN - 1;
    let row = |index: i32| {
        Text::new(right, STATUS_MARGIN + index * STATUS_ROW_HEIGHT as i32)
            .with_font(&PROFONT_9_POINT)
            .with_style(TextStyleBuilder::new().alignment(Alignment::Right).baseline(Baseline::Top).build())
    };
    // Share a single refresh for the temperature and clock before powering down.
    let footer_y = eink.size().height as i32 - 8 - STATUS_ROW_HEIGHT as i32;
    let footer = Text::new(STATUS_MARGIN, footer_y).with_style(
        TextStyleBuilder::new().baseline(Baseline::Bottom).line_height(LineHeight::Pixels(STATUS_ROW_HEIGHT)).build(),
    );
    let ctx = EinkContext {
        eink,
        temperature: TemperatureControl::new(),
        car: row(0),
        dashboard: row(1),
        radio: row(2),
        footer,
    };
    let mut machine = Eink::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
