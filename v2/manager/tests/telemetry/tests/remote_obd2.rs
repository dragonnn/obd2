//! Exercise the firmware's actual car statechart with both CAN destinations observed.
#![allow(dead_code)]
extern crate self as defmt;
pub use types::macros::Format;

macro_rules! info {
    ($($args:tt)*) => {};
}
macro_rules! warn {
    ($($args:tt)*) => {};
}

mod rtc {
    pub fn set_rtc_time_utc(_: &types::GnssFix) {}
}

mod tasks {
    pub mod radio {
        pub fn keep_on(_: bool) {}
    }
}

mod prelude {
    use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
    pub use types::RxFrame as RadioEvent;

    pub static OBD2_REQUESTS: Channel<CriticalSectionRawMutex, types::Obd2Frame, 8> = Channel::new();
    pub type DashboardObd2RequestSender =
        embassy_sync::channel::Sender<'static, CriticalSectionRawMutex, types::Obd2Frame, 8>;
    pub fn dashboard_obd2_request_sender() -> DashboardObd2RequestSender {
        OBD2_REQUESTS.sender()
    }

    pub struct RadioReceiver;
    impl RadioReceiver {
        pub async fn next_message_pure(&mut self) -> RadioEvent {
            core::future::pending().await
        }
    }
    pub fn radio_event_receiver() -> RadioReceiver {
        RadioReceiver
    }

    pub enum DashboardEvent {
        PowerOn,
        PowerOff,
    }
    pub enum EinkCarState {
        IgnitionOn,
        IgnitionOff,
        Charging,
        CheckCharging,
        Shutdown,
    }
    pub enum EinkEvent {
        CarState(EinkCarState),
    }
    pub enum TelemetryEvent {
        CarState(types::State),
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Obd2PidSets {
        IgnitionOn,
        IgnitionOff,
        Charging,
        None,
    }
    #[derive(Debug, PartialEq)]
    pub enum Obd2Event {
        SelectSet(Obd2PidSets),
        Custom(types::Obd2Frame),
    }
    pub static LOCAL: Channel<CriticalSectionRawMutex, Obd2Event, 8> = Channel::new();
    pub struct Obd2Sender;
    impl Obd2Sender {
        pub fn try_send(&self, event: Obd2Event) -> Result<(), ()> {
            LOCAL.try_send(event).map_err(|_| ())
        }
        pub async fn send(&self, event: Obd2Event) -> Result<(), ()> {
            self.try_send(event)
        }
    }
    pub fn obd2_event_sender() -> Obd2Sender {
        Obd2Sender
    }

    pub struct Sink;
    impl Sink {
        pub async fn send<T>(&self, _: T) -> Result<(), ()> {
            Ok(())
        }
    }
    pub type DashboardSender = Sink;
    pub type EinkSender = Sink;
    pub type TelemetrySender = Sink;
    pub fn dashboard_event_sender() -> Sink {
        Sink
    }
    pub fn eink_event_sender() -> Sink {
        Sink
    }
    pub fn telemetry_event_sender() -> Sink {
        Sink
    }
}

mod car {
    use crate::Format;
    include!("../../../src/tasks/car/state/mod.rs");

    use embassy_futures::block_on;
    use embassy_time::{Duration, MockDriver};

    #[test]
    fn only_ignition_on_delegates_and_leaving_it_cancels_unsent_work() {
        let clock = MockDriver::get();
        clock.reset();
        let mut car = Car::new_local(CarContext {
            dashboard_event_sender: dashboard_event_sender(),
            dashboard_obd2_request_sender: dashboard_obd2_request_sender(),
            eink_event_sender: eink_event_sender(),
            obd2_event_sender: obd2_event_sender(),
            telemetry_event_sender: telemetry_event_sender(),
            radio_event_receiver: radio_event_receiver(),
            last_ignition_on: None,
        });
        block_on(car.step(hsmc::Duration::ZERO));
        let frame = Obd2Frame { pid: 0x7df, data: vec![2, 1, 13] };
        let request = || CarEvent::Radio(RadioEvent::Obd2Frame(frame.clone()));
        let check = |car: &mut Car, state| {
            assert_eq!(car.current_state(), state);
            while let Ok(event) = LOCAL.try_receive() {
                assert!(matches!(event, Obd2Event::SelectSet(_)));
            }
            block_on(car.dispatch(request())).unwrap();
            if state == CarState::IgnitionOn {
                assert_eq!(OBD2_REQUESTS.try_receive().unwrap(), frame);
            } else {
                assert_eq!(LOCAL.try_receive().unwrap(), Obd2Event::Custom(frame.clone()));
            }
            assert!(OBD2_REQUESTS.is_empty() && LOCAL.is_empty());
            assert_eq!(car.current_state(), state);
        };
        check(&mut car, CarState::AwaitIgnition);
        block_on(car.dispatch(CarEvent::IgnitionOn)).unwrap();
        check(&mut car, CarState::IgnitionOn);
        block_on(car.dispatch(request())).unwrap();
        block_on(car.dispatch(CarEvent::IgnitionOff)).unwrap();
        check(&mut car, CarState::IgnitionOff);
        block_on(car.dispatch(CarEvent::Charging(ChargingEvent::Check(false)))).unwrap();
        check(&mut car, CarState::CheckCharging);
        block_on(car.dispatch(CarEvent::Charging(ChargingEvent::Confirmed))).unwrap();
        check(&mut car, CarState::Charging);
        block_on(car.dispatch(CarEvent::IgnitionOn)).unwrap();
        block_on(car.dispatch(CarEvent::IgnitionOff)).unwrap();
        clock.advance(Duration::from_secs(11));
        block_on(car.dispatch(CarEvent::Obd2PidSetResultAll(Obd2PidSets::IgnitionOff, true))).unwrap();
        block_on(car.step(hsmc::Duration::ZERO));
        check(&mut car, CarState::Shutdown);
    }
}
