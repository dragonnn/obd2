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
    tasks::{dashboard::state::DashboardState, radio::RadioState},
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
}

pub struct EinkContext {
    eink: BoardEink,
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

        on(CarState(_)) => StatusUpdate;
        on(DashboardState(_)) => StatusUpdate;
        on(RadioState(_)) => StatusUpdate;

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
            Ok(Ok(())) => info!("eink startup clear complete"),
            Ok(Err(error)) => warn!("eink startup clear failed: {}", error),
            Err(_) => warn!("eink startup clear timed out"),
        }
    }
}

impl EinkSleepActions for EinkActionContext<'_> {
    async fn on_enter(&mut self) {
        /*if !self.needs_wakeup {
            match with_timeout(REFRESH_TIMEOUT, self.eink.flush_full()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => warn!("eink refresh before power-off failed: {}", error),
                Err(_) => warn!("eink refresh before power-off timed out"),
            }
        }*/
        self.eink.power_off();
        self.needs_wakeup = true;
        info!("eink powered off, RST low");
    }
}

impl EinkStatusUpdateActions for EinkActionContext<'_> {
    async fn display_state(&mut self) {
        let (row, label, changed) = match *self.triggering_event().expect("StatusUpdate requires a state event") {
            EinkEvent::CarState(state) => {
                let changed = self.car_state.replace(state) != Some(state);
                (0, heapless::format!(64; "Car: {state}").unwrap(), changed)
            }
            EinkEvent::DashboardState(state) => {
                let changed = self.dashboard_state.replace(state) != Some(state);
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
                (1, heapless::format!(64; "Dashboard: {parent}{state:?}").unwrap(), changed)
            }
            EinkEvent::RadioState(state) => {
                let changed = self.radio_state.replace(state) != Some(state);
                (2, heapless::format!(64; "Sync: {state}").unwrap(), changed)
            }
        };

        let needs_full_refresh = self.needs_full_refresh;
        if !changed && !needs_full_refresh {
            return;
        }
        let label = label.as_str();

        let needs_wakeup = self.needs_wakeup;
        info!("eink update {}, wakeup_required={}", label, needs_wakeup);
        let eink = &mut self.eink;
        let row_offset = row * STATUS_ROW_HEIGHT;
        // Rotate90 maps screen rows to native X. Align the windows to separate RAM bytes.
        let row_top = WIDTH % 8 + row_offset;
        let row_width = eink.size().width - 2 * STATUS_MARGIN;
        if changed {
            let region = Rectangle::new(
                Point::new(STATUS_MARGIN as i32, row_top as i32),
                Size::new(row_width, STATUS_ROW_HEIGHT),
            );
            eink.fill_solid(&region, BACKGROUND_COLOR).unwrap();

            let font = MonoTextStyle::new(&PROFONT_9_POINT, FOREGROUND_COLOR);
            let style = TextStyleBuilder::new().alignment(Alignment::Right).baseline(Baseline::Top).build();
            let top_right = Point::new(region.columns().end - 1, (STATUS_MARGIN + row_offset) as i32);
            Text::with_text_style(label, top_right, font, style).draw(&mut eink.clipped(&region)).unwrap();
        }

        let panel_x = WIDTH - row_top - STATUS_ROW_HEIGHT;
        let started = Instant::now();
        let result = with_timeout(REFRESH_TIMEOUT, async {
            if needs_wakeup {
                eink.wakeup().await?;
            }
            if needs_full_refresh {
                return Ok(eink.flush_full().await?);
            }
            let result = {
                let mut update = eink.prepare_partial_update(panel_x, STATUS_MARGIN, STATUS_ROW_HEIGHT, row_width)?;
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
            Ok(Ok(())) => info!("eink update completed in {} ms", started.elapsed().as_millis()),
            Ok(Err(error)) => warn!("e-ink update for {} failed: {}", label, error),
            Err(_) => warn!("e-ink update for {} timed out", label),
        }
        info!("eink idle, power-off in {} s without another update", IDLE_TIMEOUT.as_secs());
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
