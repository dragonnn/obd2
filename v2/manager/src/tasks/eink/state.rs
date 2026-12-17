use chrono::Timelike;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration as TimeDuration, Instant, with_timeout};
use embedded_graphics::{
    draw_target::DrawTargetExt,
    mono_font::MonoTextStyle,
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::Rectangle,
    text::{Alignment, Baseline, Text, TextStyleBuilder},
};
use hsmc::{Duration, statechart};
use profont::PROFONT_9_POINT;

use crate::{
    board::eink::{DisplayRotation, Eink as BoardEink, PartialUpdateError, WIDTH},
    tasks::{dashboard::state::DashboardState, radio::RadioState, telemetry::TemperatureControl},
};

const REFRESH_TIMEOUT: TimeDuration = TimeDuration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const BACKGROUND_COLOR: BinaryColor = BinaryColor::On;
const FOREGROUND_COLOR: BinaryColor = BinaryColor::Off;
const STATUS_MARGIN: u32 = 6;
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

#[derive(Debug, Clone)]
pub enum EinkEvent {
    CarState(EinkCarState),
    DashboardState(DashboardState),
    RadioState(RadioState),
    Refresh(u32),
}

pub struct EinkContext {
    eink: BoardEink,
    temperature: TemperatureControl,
    needs_wakeup: bool,
    needs_full_refresh: bool,
    car_state: Option<EinkCarState>,
    dashboard_state: Option<DashboardState>,
    radio_state: Option<RadioState>,
}

statechart! {
    Eink {
        context: EinkContext;
        events: EinkEvent;
        default(Init);

        on(CarState(_)) => update_row;
        on(DashboardState(_)) => update_row;
        on(RadioState(_)) => update_row;

        on(Refresh(_)) => StatusUpdate;

        state Init {
            entry: clear_display;
            default(Idle);
        }

        state Sleep {
            entry: on_enter;
        }

        state StatusUpdate {
            entry: display_state;
            default(Idle);
        }

        state Idle {
            on(after IDLE_TIMEOUT) => Sleep;
        }
    }
}

impl EinkInitActions for EinkActionContext<'_> {
    async fn clear_display(&mut self) {
        info!("eink startup clear");
        self.eink.clear(BACKGROUND_COLOR).unwrap();
        let result = with_timeout(REFRESH_TIMEOUT, async {
            self.eink.init().await?;
            self.eink.flush_full().await
        })
        .await;

        self.needs_wakeup = !matches!(result, Ok(Ok(())));
        self.needs_full_refresh = self.needs_wakeup;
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
        let clock = heapless::format!(8; "{:02}:{:02}:{:02}", time.hour(), time.minute(), time.second()).unwrap();
        let temperature = match self.temperature.get() {
            Some(celsius) => heapless::format!(12; "{celsius:.1} °C").unwrap(),
            None => heapless::String::try_from("--.- °C").unwrap(),
        };
        // Rotate90 maps the bottom inset to native X. Refresh both lines in one window.
        let panel_x = STATUS_MARGIN.next_multiple_of(8);
        let size = Size::new(PROFONT_9_POINT.character_size.width * 8, 2 * STATUS_ROW_HEIGHT);
        let top = self.eink.size().height - panel_x - size.height;
        let region = Rectangle::new(Point::new(STATUS_MARGIN as i32, top as i32), size);
        self.eink.fill_solid(&region, BACKGROUND_COLOR).unwrap();
        let font = MonoTextStyle::new(&PROFONT_9_POINT, FOREGROUND_COLOR);
        let mut bottom_left = region.top_left + Point::new(0, STATUS_ROW_HEIGHT as i32);
        for label in [temperature.as_str(), clock.as_str()] {
            Text::with_baseline(label, bottom_left, font, Baseline::Bottom)
                .draw(&mut self.eink.clipped(&region))
                .unwrap();
            bottom_left.y += STATUS_ROW_HEIGHT as i32;
        }
        self.flush_region(panel_x, size).await;

        if let Err(error) = self.eink.power_off().await {
            warn!("eink analog shutdown failed: {}", error);
        }
        self.needs_wakeup = true;
        info!("eink powered off, RST low");
    }
}

impl EinkActions for EinkActionContext<'_> {
    // An action without a transition leaves Sleep and the Idle timer untouched.
    async fn update_row(&mut self) {
        let (row, label) = match *self.triggering_event().expect("update_row requires a state event") {
            EinkEvent::CarState(state) => {
                if self.car_state.replace(state) == Some(state) && !self.needs_full_refresh {
                    return;
                }
                (0, heapless::format!(64; "Car: {state}").unwrap())
            }
            EinkEvent::DashboardState(state) => {
                if self.dashboard_state.replace(state) == Some(state) && !self.needs_full_refresh {
                    return;
                }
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
                (1, heapless::format!(64; "Dashboard: {parent}{state:?}").unwrap())
            }
            EinkEvent::RadioState(state) => {
                if self.radio_state.replace(state) == Some(state) && !self.needs_full_refresh {
                    return;
                }
                (2, heapless::format!(64; "Sync: {state}").unwrap())
            }
            EinkEvent::Refresh(_) => unreachable!(),
        };
        trace!("eink update {}, wakeup_required={}", label.as_str(), self.needs_wakeup);
        let eink = &mut self.eink;
        let row_offset = row * STATUS_ROW_HEIGHT;
        // Rotate90 maps screen rows to native X. Align the windows to separate RAM bytes.
        let row_top = WIDTH % 8 + row_offset;
        let row_width = eink.size().width - 2 * STATUS_MARGIN;
        let region =
            Rectangle::new(Point::new(STATUS_MARGIN as i32, row_top as i32), Size::new(row_width, STATUS_ROW_HEIGHT));
        eink.fill_solid(&region, BACKGROUND_COLOR).unwrap();

        let font = MonoTextStyle::new(&PROFONT_9_POINT, FOREGROUND_COLOR);
        let style = TextStyleBuilder::new().alignment(Alignment::Right).baseline(Baseline::Top).build();
        let top_right = Point::new(region.columns().end - 1, (STATUS_MARGIN + row_offset) as i32);
        Text::with_text_style(label.as_str(), top_right, font, style).draw(&mut eink.clipped(&region)).unwrap();
        self.emit(EinkEvent::Refresh(WIDTH - row_top - STATUS_ROW_HEIGHT)).unwrap();
    }
}

impl EinkStatusUpdateActions for EinkActionContext<'_> {
    async fn display_state(&mut self) {
        let Some(&EinkEvent::Refresh(panel_x)) = self.triggering_event() else { unreachable!() };
        let row_width = self.eink.size().width - 2 * STATUS_MARGIN;
        self.flush_region(panel_x, Size::new(row_width, STATUS_ROW_HEIGHT)).await;
        trace!("eink idle, power-off in {} s without another update", IDLE_TIMEOUT.as_secs());
    }
}

impl EinkActionContext<'_> {
    async fn flush_region(&mut self, panel_x: u32, size: Size) {
        let needs_full_refresh = self.needs_full_refresh;
        let needs_wakeup = self.needs_wakeup;
        let eink = &mut self.eink;
        let started = Instant::now();
        let result = with_timeout(REFRESH_TIMEOUT, async {
            if needs_wakeup {
                eink.wakeup().await?;
            }
            if needs_full_refresh {
                return Ok(eink.flush_full().await?);
            }
            let result = {
                let mut update = eink.prepare_partial_update(panel_x, STATUS_MARGIN, size.height, size.width)?;
                update.flush().await
            };
            match result {
                Err(PartialUpdateError::NeedsFullRefresh) => Ok(eink.flush().await?),
                result => result,
            }
        })
        .await;

        // After a failure, restore all rows from the framebuffer on the next update.
        self.needs_wakeup = !matches!(result, Ok(Ok(())));
        self.needs_full_refresh = self.needs_wakeup;
        match result {
            Ok(Ok(())) => trace!("eink update completed in {} ms", started.elapsed().as_millis()),
            Ok(Err(error)) => warn!("e-ink update at x={} failed: {}", panel_x, error),
            Err(_) => warn!("e-ink update at x={} timed out", panel_x),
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
    let ctx = EinkContext {
        eink,
        temperature: TemperatureControl::new(),
        needs_wakeup: true,
        needs_full_refresh: false,
        car_state: None,
        dashboard_state: None,
        radio_state: None,
    };
    let mut machine = Eink::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
