use crate::board::Eink as BoardEink;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use hsmc::statechart;

use crate::prelude::*;

#[derive(Debug, Clone)]
pub enum EinkEvent {
    IgnitionOn,
    IgnitionOff,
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
        }
    }
}

impl EinkSleepActions for EinkActionContext<'_> {
    async fn on_enter(&mut self) {
        if let Err(err) = self.eink.sleep().await {
            error!("eink sleep failed");
        }
        info!("eink suspended");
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
