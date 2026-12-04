use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use hsmc::statechart;
use types::Pid;

use crate::prelude::*;

#[derive(Debug, Clone)]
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
            entry: on_enter;
            on(IgnitionOn) => IgnitionOn;
        }

        state IgnitionOn {
            entry: on_enter;
            on(IgnitionOff) => IgnitionOff;
        }
    }
}

impl CarIgnitionOffActions for CarActionContext<'_> {
    async fn on_enter(&mut self) {
        // In a real firmware this might `radio.start_rx().await` or
        // `display.flush().await` — actions are `async fn` under the
        // embassy feature so peripheral calls can run inline.
        info!("ignition off enter");
        self.lyra_event_sender.send(LyraEvent::PowerOff).await.ok();
        self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOff)).await.ok();
    }
}

impl CarIgnitionOnActions for CarActionContext<'_> {
    async fn on_enter(&mut self) {
        // In a real firmware this might `radio.start_rx().await` or
        // `display.flush().await` — actions are `async fn` under the
        // embassy feature so peripheral calls can run inline.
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
