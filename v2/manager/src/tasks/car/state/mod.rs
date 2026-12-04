use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use hsmc::statechart;
use types::Pid;

use crate::prelude::*;

mod ignition_off;

#[derive(Debug, Clone, Format)]
pub enum CarEvent {
    IgnitionOn,
    IgnitionOff,
    Obd2Pid(Pid),
    Obd2PidSetResultAll(bool),
    Obd2PidSetResultAny(bool),
}

pub struct CarContext {
    lyra_event_sender: LyraSender,
    obd2_event_sender: Obd2Sender,
}

statechart! {
    Car {
        context: CarContext;
        events: CarEvent;
        default(AwaitIgnition);

        state AwaitIgnition {
            on(IgnitionOff) => IgnitionOff;
            on(IgnitionOn) => IgnitionOn;
        }

        state IgnitionOff {
            local: ignition_off::IgnitionOffContext;
            entry: on_enter;
            on(IgnitionOn) => IgnitionOn;
            on(Obd2Pid(pid: Pid)) => pid;
        }

        state IgnitionOn {
            entry: on_enter;
            on(IgnitionOff) => IgnitionOff;
        }
    }
}

impl CarIgnitionOnActions for CarActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("ignition on enter");
        self.lyra_event_sender.send(LyraEvent::PowerOn).await.ok();
        self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOn)).await.ok();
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
    let ctx = CarContext { lyra_event_sender: lyra_event_sender(), obd2_event_sender: obd2_event_sender() };
    let mut machine = Car::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
