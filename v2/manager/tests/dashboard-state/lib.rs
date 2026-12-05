//! Runs the actual firmware statechart with a mock clock, power latch and
//! outgoing RPC transport. No hardware is accessed.
#![allow(dead_code)]

macro_rules! info {
    ($($args:tt)*) => {};
}
macro_rules! warn {
    ($($args:tt)*) => {};
}

mod prelude {
    use embassy_sync::{
        blocking_mutex::raw::CriticalSectionRawMutex,
        channel::{Channel, Sender},
    };

    use crate::dashboard::state::DashboardState;
    #[cfg(test)]
    pub use crate::dashboard::state::{DashboardEvent, DashboardSender, sender as dashboard_event_sender};

    pub enum EinkEvent {
        DashboardState(DashboardState),
    }

    pub type EinkSender = Sender<'static, CriticalSectionRawMutex, EinkEvent, 8>;

    pub fn eink_event_sender() -> EinkSender {
        static EVENTS: Channel<CriticalSectionRawMutex, EinkEvent, 8> = Channel::new();
        EVENTS.sender()
    }
}

#[cfg(test)]
mod car {
    pub mod state {
        include!("../../src/tasks/car/state.rs");

        pub(crate) fn new_local(dashboard_event_sender: DashboardSender) -> Car {
            Car::new_local(CarContext { dashboard_event_sender })
        }
    }
}

pub mod board {
    use embassy_time::{Duration, Timer};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    pub struct DashboardPower(pub Arc<Mutex<Vec<bool>>>, pub Option<Duration>);

    impl DashboardPower {
        pub async fn power_on(&mut self) {
            self.0.lock().unwrap().push(true);
        }

        pub async fn power_off(&mut self) {
            if let Some(delay) = self.1 {
                Timer::after(delay).await;
            }
            self.0.lock().unwrap().push(false);
        }

        pub fn is_on(&self) -> bool {
            self.0.lock().unwrap().last().copied().unwrap_or(false)
        }
    }
}

pub mod dashboard {
    pub mod rpc {
        use std::sync::{Arc, Mutex};

        use protocol::ControlId;
        use postcard_rpc::{Topic, header::VarSeq};

        #[derive(Clone, Default)]
        pub struct RpcSender(pub Arc<Mutex<Vec<(&'static str, ControlId)>>>);

        impl RpcSender {
            pub async fn publish<T: Topic<Message = ControlId>>(
                &self,
                _seq: VarSeq,
                id: &ControlId,
            ) -> Result<(), core::convert::Infallible> {
                self.0.lock().unwrap().push((T::PATH, *id));
                Ok(())
            }

            pub fn last<T: Topic>(&self) -> ControlId {
                self.0
                    .lock()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|(path, _)| *path == T::PATH)
                    .unwrap()
                    .1
            }

            pub fn count<T: Topic>(&self) -> usize {
                self.0
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(path, _)| *path == T::PATH)
                    .count()
            }
        }
    }

    pub mod state {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../src/tasks/dashboard/state.rs"
        ));

        #[cfg(test)]
        mod tests {
            include!(concat!(env!("CARGO_MANIFEST_DIR"), "/cases.rs"));
        }
    }
}
