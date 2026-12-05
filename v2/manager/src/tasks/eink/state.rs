use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, with_timeout};
use embedded_graphics::{
    mono_font::MonoTextStyle,
    pixelcolor::BinaryColor,
    prelude::*,
    text::{Alignment, Baseline, Text, TextStyleBuilder},
};
use hsmc::statechart;
use profont::PROFONT_10_POINT;

use crate::board::eink::{DisplayRotation, Eink as BoardEink};

const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
const STATUS_MARGIN: i32 = 6;

#[derive(Debug, Clone)]
pub enum EinkEvent {
    IgnitionOn,
    IgnitionOff,
    Charging,
    CheckCharging,
    Shutdown,
}

pub struct EinkContext {
    eink: BoardEink,
}

statechart! {
    Eink {
        context: EinkContext;
        events: EinkEvent;
        default(Sleep);

        state Sleep {
            entry: on_enter;
            on(IgnitionOn) => display_state;
            on(IgnitionOff) => display_state;
            on(Charging) => display_state;
            on(CheckCharging) => display_state;
            on(Shutdown) => display_state;
        }
    }
}

impl EinkSleepActions for EinkActionContext<'_> {
    async fn on_enter(&mut self) {
        self.eink.set_rotation(DisplayRotation::Rotate90);
        self.eink.power_off();
        info!("eink powered off");
    }

    async fn display_state(&mut self) {
        let label = match self.triggering_event().unwrap() {
            EinkEvent::IgnitionOn => "IgnitionOn",
            EinkEvent::IgnitionOff => "IgnitionOff",
            EinkEvent::Charging => "Charging",
            EinkEvent::CheckCharging => "CheckCharging",
            EinkEvent::Shutdown => "Shutdown",
        };

        let eink = &mut self.eink;
        let font = MonoTextStyle::new(&PROFONT_10_POINT, BinaryColor::On);
        let style = TextStyleBuilder::new().alignment(Alignment::Right).baseline(Baseline::Top).build();
        let top_right = Point::new(eink.size().width as i32 - 1 - STATUS_MARGIN, STATUS_MARGIN);
        eink.clear(BinaryColor::Off).unwrap();
        Text::with_text_style(label, top_right, font, style).draw(eink).unwrap();

        let result = with_timeout(REFRESH_TIMEOUT, async {
            eink.wakeup().await?;
            eink.flush().await
        })
        .await;
        eink.power_off();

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
    let ctx = EinkContext { eink };
    let mut machine = Eink::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
