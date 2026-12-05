use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, with_timeout};
use embedded_graphics::{
    mono_font::MonoTextStyle,
    pixelcolor::BinaryColor,
    prelude::*,
    text::{Alignment, Baseline, Text, TextStyleBuilder},
};
use hsmc::statechart;
use profont::PROFONT_9_POINT;

use crate::{
    board::eink::{DisplayRotation, Eink as BoardEink},
    tasks::dashboard::state::DashboardState,
};

const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
const STATUS_MARGIN: i32 = 6;

#[derive(Debug, Clone, Copy, strum::Display)]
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
}

pub struct EinkContext {
    eink: BoardEink,
    car_state: EinkCarState,
    dashboard_state: DashboardState,
}

statechart! {
    Eink {
        context: EinkContext;
        events: EinkEvent;
        default(Sleep);

        on(CarState(_)) => StatusUpdate;
        on(DashboardState(_)) => StatusUpdate;

        state Sleep {
            entry: on_enter;
        }

        state StatusUpdate {
            entry: display_state;
            default(Sleep);
        }
    }
}

impl EinkSleepActions for EinkActionContext<'_> {
    async fn on_enter(&mut self) {
        self.eink.set_rotation(DisplayRotation::Rotate90);
        self.eink.power_off();
        info!("eink powered off");
    }
}

impl EinkStatusUpdateActions for EinkActionContext<'_> {
    async fn display_state(&mut self) {
        match self.triggering_event() {
            Some(EinkEvent::CarState(state)) => self.car_state = *state,
            Some(EinkEvent::DashboardState(state)) => self.dashboard_state = *state,
            None => unreachable!("StatusUpdate requires a state event"),
        }
        let parent = match self.dashboard_state {
            DashboardState::CutPower | DashboardState::MinimumOffTime | DashboardState::ReadyToPowerOn => "PowerOff-",
            DashboardState::Starting | DashboardState::Online | DashboardState::Retry => "PowerOn-",
            DashboardState::AwaitShutdownAck | DashboardState::PingUntilSilent | DashboardState::WaitBeforePowerOff => {
                "Stopping-"
            }
            _ => "",
        };
        let label =
            heapless::format!(64; "Car: {}\nDashboard: {parent}{:?}", self.car_state, self.dashboard_state).unwrap();
        let label = label.as_str();

        let eink = &mut self.eink;
        let font = MonoTextStyle::new(&PROFONT_9_POINT, BinaryColor::On);
        let style = TextStyleBuilder::new().alignment(Alignment::Right).baseline(Baseline::Top).build();
        let top_right = Point::new(eink.size().width as i32 - 1 - STATUS_MARGIN, STATUS_MARGIN);
        eink.clear(BinaryColor::Off).unwrap();
        Text::with_text_style(label, top_right, font, style).draw(eink).unwrap();

        let result = with_timeout(REFRESH_TIMEOUT, async {
            eink.wakeup().await?;
            eink.flush().await
        })
        .await;

        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!("e-ink update for {} failed: {}", label, error),
            Err(_) => warn!("e-ink update for {} timed out", label),
        }
    }
}

pub const QN: usize = 8;

pub static EVENT_CHAN: Channel<CriticalSectionRawMutex, EinkEvent, QN> = Channel::new();

pub fn sender() -> EinkSender {
    EinkSender::from_channel(&EVENT_CHAN)
}

#[embassy_executor::task]
pub async fn run(eink: BoardEink) {
    info!("state task");
    let ctx = EinkContext {
        eink,
        car_state: EinkCarState::AwaitIgnition,
        dashboard_state: DashboardState::AwaitPowerRequest,
    };
    let mut machine = Eink::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
