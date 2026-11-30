use core::any::TypeId;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::Instant;
use embassy_time::Timer;
use embedded_can::{Frame as _, Id};
use heapless::index_map::{Entry, FnvIndexMap};
use hsmc::Duration;
use hsmc::statechart;
use mcp251xfd::{Frame, ReceivedFrame};
use types::pids::CanFrame;

mod charging;
mod ignition_off;
mod ignition_on;
mod request;

use crate::prelude::*;

use crate::board::{Can, CanError};

pub struct Obd2 {
    can: Can,

    obd2_message_buffer: &'static mut heapless::Vec<u8, 4095>,
    obd2_pid_errors: FnvIndexMap<TypeId, usize, 32>,
    obd2_pid_errors_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods_disable: bool,
}

pub enum Obd2Error {
    Can(CanError),
    Parse,
    DataNotFound,
    FrameToShort,
}

impl From<CanError> for Obd2Error {
    fn from(error: CanError) -> Self {
        Self::Can(error)
    }
}

impl Obd2 {
    pub fn new(can: Can) -> Self {
        static OBD2_MESSAGE_BUFFER_STATIC: static_cell::StaticCell<heapless::Vec<u8, 4095>> =
            static_cell::StaticCell::new();

        let obd2_message_buffer = OBD2_MESSAGE_BUFFER_STATIC.init_with(|| heapless::Vec::new());
        let obd2_pid_errors = FnvIndexMap::new();
        let obd2_pid_errors_periods = FnvIndexMap::new();
        let obd2_pid_periods = FnvIndexMap::new();

        Self {
            can,
            obd2_message_buffer,
            obd2_pid_errors_periods,
            obd2_pid_errors,
            obd2_pid_periods,
            obd2_pid_periods_disable: false,
        }
    }

    pub fn enable_obd2_pid_periods(&mut self) {
        self.obd2_pid_periods_disable = false;
    }

    pub fn disable_obd2_pid_periods(&mut self) {
        self.obd2_pid_periods_disable = true;
    }

    pub fn clear_pid_errors(&mut self) {
        self.obd2_pid_errors.clear();
        self.obd2_pid_errors_periods.clear();
    }

    pub async fn handle_types<P: types::pids::PidTrait>(&mut self) -> bool {
        todo!()
    }

    pub async fn reset(&mut self) {
        self.can.init().await.ok();
    }

    pub async fn sleep(&mut self) {
        if let Err(err) = self.can.sleep().await {
            error!("obd2 can sleep failed");
        }
    }

    pub async fn wake(&mut self) {
        if let Err(err) = self.can.wake().await {
            error!("obd2 can sleep failed");
        }
    }
}

#[derive(Format, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Obd2PidSets {
    IgnitionOn,
    IgnitionOff,
    Charging,
    None,
}
#[derive(Debug, Clone)]
pub enum Obd2Event {
    SelectSet(Obd2PidSets),
}

pub struct Obd2Context {
    obd2: Obd2,
}

statechart! {
    Obd2State {
        context: Obd2Context;
        events: Obd2Event;
        default(Sleep);

        on(SelectSet(Obd2PidSets::IgnitionOn)) => IgnitionOn;
        on(SelectSet(Obd2PidSets::IgnitionOff)) => IgnitionOff;
        on(SelectSet(Obd2PidSets::Charging)) => Charging;
        on(SelectSet(Obd2PidSets::None)) => Sleep;

        state Sleep {
            entry: on_enter;
        }

        state IgnitionOn {
            entry: on_enter;
            on(every Duration::from_millis(110)) => read;
        }

        state IgnitionOff {
            entry: on_enter;
            on(every Duration::from_secs(1)) => read;
        }

        state Charging {
            entry: on_enter;
            on(every Duration::from_secs(1)) => read;
        }
    }
}

impl Obd2StateSleepActions for Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.sleep().await;
    }
}

pub const QN: usize = 8;

pub static EVENT_CHAN: Channel<CriticalSectionRawMutex, Obd2Event, QN> = Channel::new();

pub fn sender() -> Obd2StateSender {
    Obd2StateSender::from_channel(&EVENT_CHAN)
}

#[embassy_executor::task]
pub async fn run(mut obd2: Can) {
    Timer::after_millis(100).await;
    if let Err(err) = obd2.init().await {
        error!("can listen init failed");
    }
    Timer::after_millis(100).await;

    info!("obd2 task");
    let ctx = Obd2Context {
        obd2: Obd2::new(obd2),
    };
    let mut machine = Obd2State::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
