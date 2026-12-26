#![cfg(test)]

macro_rules! info {
    ($($args:tt)*) => {};
}
macro_rules! debug {
    ($($args:tt)*) => {};
}
macro_rules! warn {
    ($($args:tt)*) => {};
}

mod board {
    use super::{Channel, CriticalSectionRawMutex};

    pub static READINGS: Channel<CriticalSectionRawMutex, f32, 1> = Channel::new();

    pub struct Temperature;

    impl Temperature {
        pub async fn read_celsius(&mut self) -> f32 {
            READINGS.receive().await
        }
    }
}

include!("../../src/tasks/telemetry/mod.rs");

#[path = "../../src/tasks/can/obd2/refresh.rs"]
mod refresh;

mod prelude {
    pub use super::refresh::{Obd2RefreshReceiver, subscribe_to_obd2_refreshes};
    use super::{Channel, CriticalSectionRawMutex, TxFrame};

    pub type RadioSender = embassy_sync::channel::Sender<'static, CriticalSectionRawMutex, TxFrame, 1>;
    pub static OUT: Channel<CriticalSectionRawMutex, TxFrame, 1> = Channel::new();

    pub fn radio_event_sender() -> RadioSender {
        OUT.sender()
    }
}

use core::{
    pin::pin,
    task::{Context, Waker},
};

use embassy_futures::block_on;
use embassy_time::MockDriver;
use prelude::OUT;
use strum::IntoEnumIterator;
use types::VehicleSpeedPid;

fn speed(value: u8) -> Pid {
    Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: value })
}

#[test]
fn all_pid_kinds_fit_in_one_flush() {
    let mut store = PidReports::new();
    for pid in Pid::iter() {
        store.update(Source::LocalCan, pid);
    }

    let out = Channel::<CriticalSectionRawMutex, TxFrame, 1>::new();
    let mut pending = store.pending_reports();
    for pid in Pid::iter() {
        store.queue_next_frame(&mut pending, out.dyn_sender());
        assert_eq!(out.try_receive().unwrap(), TxFrame::Obd2Pid(pid));
    }
    assert!(pending.is_empty());
}

#[test]
fn pending_reports_follow_pid_kinds_across_replacements() {
    let mut store = PidReports::new();
    let out = Channel::<CriticalSectionRawMutex, TxFrame, 1>::new();
    store.update(Source::Dashboard, speed(10));
    store.update(Source::Dashboard, Pid::OnBoardChargerPid(Default::default()));
    store.record_error(PidError::BmsPid);
    store.record_error(PidError::AcPid);
    let mut pending = store.pending_reports();

    // Replacing the first reading should not affect the pending charger report.
    store.update(Source::LocalCan, speed(20));
    store.queue_next_frame(&mut pending, out.dyn_sender());
    assert!(matches!(
        out.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 20 }))
    ));
    store.update(Source::Dashboard, speed(30));
    store.queue_next_frame(&mut pending, out.dyn_sender());
    assert!(matches!(out.try_receive().unwrap(), TxFrame::Obd2Pid(Pid::OnBoardChargerPid(_))));

    // A new error must wait for the next flush even as the earlier errors leave.
    store.record_error(PidError::IcuPid);
    for error in [PidError::BmsPid, PidError::AcPid] {
        store.queue_next_frame(&mut pending, out.dyn_sender());
        assert_eq!(out.try_receive().unwrap(), TxFrame::Obd2PidError(error));
    }
    assert!(pending.is_empty());
    let mut next = store.pending_reports();
    store.queue_next_frame(&mut next, out.dyn_sender());
    assert!(matches!(
        out.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 30 }))
    ));
    store.queue_next_frame(&mut next, out.dyn_sender());
    assert_eq!(out.try_receive().unwrap(), TxFrame::Obd2PidError(PidError::IcuPid));
    assert!(next.is_empty());
    assert!(store.pending_reports().is_empty());
}

#[test]
fn failure_removes_only_the_failed_pid_even_during_a_flush() {
    let mut store = PidReports::new();
    let out = Channel::<CriticalSectionRawMutex, TxFrame, 1>::new();
    store.update(Source::Dashboard, speed(42));
    store.update(Source::LocalCan, Pid::BmsPid(Default::default()));
    let mut pending = store.pending_reports();

    store.record_error(PidError::VehicleSpeedPid);
    assert!(store.get(PidKind::VehicleSpeedPid).is_none());
    store.queue_next_frame(&mut pending, out.dyn_sender());
    assert!(matches!(out.try_receive().unwrap(), TxFrame::Obd2Pid(Pid::BmsPid(_))));
    assert!(pending.is_empty());

    let mut errors = store.pending_reports();
    store.queue_next_frame(&mut errors, out.dyn_sender());
    assert_eq!(out.try_receive().unwrap(), TxFrame::Obd2PidError(PidError::VehicleSpeedPid));
    assert!(errors.is_empty());

    store.update(Source::LocalCan, speed(12));
    let mut recovered = store.pending_reports();
    store.queue_next_frame(&mut recovered, out.dyn_sender());
    assert!(matches!(
        out.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 12 }))
    ));
}

// Exercise the firmware run loop, including cancellation of its during activity.
// One session owns the static event queue, store and mock clock.
#[test]
fn reporting_session() {
    let clock = MockDriver::get();
    clock.reset();
    let context = TelemetryContext::new(radio_event_sender());
    let mut machine = Telemetry::new(context, &EVENTS);
    let mut task = pin!(machine.run());
    let mut poll = |ms| {
        clock.advance(TimeDuration::from_millis(ms));
        assert!(task.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    };
    let telemetry = sender();
    let state = |state| block_on(telemetry.send(TelemetryEvent::CarState(state))).unwrap();
    let dashboard = update_pid_sender(Source::Dashboard);
    let local_can = update_pid_sender(Source::LocalCan);
    let dashboard_refresh = refresh::sender();
    let local_refresh = refresh::sender();
    let mut observer = subscribe_to_obd2_refreshes();

    poll(0);
    poll(90_000);
    // Both producers can update the store before the first car state arrives.
    block_on(local_can.send(speed(10)));
    let get_speed = || match block_on(get_pid(PidKind::VehicleSpeedPid)) {
        Some((Pid::VehicleSpeedPid(pid), at)) => (pid.vehicle_speed, at),
        _ => panic!("missing speed reading"),
    };
    assert_eq!(get_speed(), (10, Instant::now()));
    assert!(!STORE.try_lock().unwrap().pending_reports().is_empty());
    block_on(dashboard.send(speed(20)));
    let updated = Instant::now();
    dashboard_refresh.send(());
    poll(15_000);
    assert_eq!(get_speed(), (20, updated));
    assert!(OUT.is_empty());
    state(State::IgnitionOn);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::IgnitionOn));

    // Clearing telemetry's stale notification does not consume another task's refresh.
    assert_eq!(observer.try_changed(), Some(()));
    assert_eq!(observer.try_changed(), None);
    let mut late_observer = subscribe_to_obd2_refreshes();
    assert_eq!(late_observer.try_changed(), None);

    // The state goes first. A refresh from before the change must not trigger the PID flush.
    poll(100);
    assert!(OUT.is_empty());
    block_on(dashboard.send(speed(22)));
    dashboard_refresh.send(());
    poll(0);
    poll(24);
    assert!(OUT.is_empty());
    poll(1);
    assert!(matches!(
        OUT.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 22 }))
    ));

    block_on(dashboard.send(speed(25)));
    assert_eq!(observer.try_changed(), Some(()));
    assert_eq!(late_observer.try_changed(), Some(()));
    // Further refreshes wait for the original periodic deadline.
    dashboard_refresh.send(());
    dashboard_refresh.send(());
    poll(0);
    for _ in 0..2 {
        block_on(dashboard.send_error(PidError::BmsPid));
    }
    poll(14_874);
    assert!(OUT.is_empty());
    poll(1);
    poll(25);
    // Compare the payload explicitly. Pid::eq ignores it.
    assert!(matches!(
        OUT.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 25 }))
    ));
    poll(24);
    assert!(OUT.is_empty());
    poll(1);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Obd2PidError(PidError::BmsPid));
    block_on(local_can.send_error(PidError::BmsPid));
    poll(25);
    assert!(OUT.is_empty());
    poll(14_925);
    assert!(OUT.is_empty());

    // Switch at t=30s. The heartbeat and charging flush are both due at t=60s.
    state(State::Charging);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::Charging));
    local_refresh.send(());
    poll(0);
    poll(25);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Obd2PidError(PidError::BmsPid));
    block_on(dashboard.send(speed(30)));
    poll(29_974);
    assert!(OUT.is_empty());
    poll(1);
    poll(0);
    // Keep the heartbeat queued while the PID becomes due.
    poll(25);
    block_on(local_can.send(speed(40)));
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::Charging));
    poll(0);
    assert!(matches!(
        OUT.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 40 }))
    ));

    state(State::IgnitionOff);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::IgnitionOff));
    // An empty cycle leaves the early flush available for the first readings.
    local_refresh.send(());
    poll(0);
    block_on(local_can.send(speed(42)));
    local_refresh.send(());
    poll(0);
    poll(25);
    assert!(matches!(
        OUT.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 42 }))
    ));
    // Repeating the same state must not rearm the early flush.
    state(State::IgnitionOff);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::IgnitionOff));
    block_on(local_can.send(speed(44)));
    local_refresh.send(());
    poll(0);
    poll(25);
    assert!(OUT.is_empty());
    // These car states share Parked, so no HSM re-entry occurs.
    block_on(local_can.send(speed(45)));
    state(State::CheckCharging);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::CheckCharging));
    local_refresh.send(());
    poll(0);
    poll(25);
    assert!(matches!(
        OUT.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 45 }))
    ));
    state(State::IgnitionOff);
    poll(0);
    // Leave the queue full while requesting a flush, then enter shutdown.
    block_on(dashboard.send(speed(50)));
    telemetry.try_send(TelemetryEvent::SendNow).unwrap();
    poll(0);
    poll(50);
    // Include a new kind that was absent from the blocked flush.
    block_on(local_can.send(Pid::OnBoardChargerPid(Default::default())));
    let shutdown = State::Shutdown(core::time::Duration::from_secs(300));
    state(shutdown.clone());
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::IgnitionOff));
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(shutdown.clone()));
    poll(25);
    assert!(matches!(
        OUT.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 50 }))
    ));
    poll(25);
    // Keep the last PID queued until the modem disconnect is due.
    poll(25);
    assert!(matches!(OUT.try_receive().unwrap(), TxFrame::Obd2Pid(Pid::OnBoardChargerPid(_))));
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Shutdown);
    poll(25);
    assert!(OUT.is_empty());
    block_on(dashboard.send(speed(60)));
    dashboard_refresh.send(());
    poll(120_000);
    assert!(OUT.is_empty());
    state(State::IgnitionOn);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::IgnitionOn));
    // The periodic timer wins when no new refresh arrives in this mode.
    poll(15_000);
    poll(25);
    assert!(matches!(
        OUT.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 60 }))
    ));
    block_on(dashboard.send(speed(70)));
    dashboard_refresh.send(());
    poll(0);
    poll(25);
    assert!(OUT.is_empty());
    poll(14_950);
    poll(25);
    assert!(matches!(
        OUT.try_receive().unwrap(),
        TxFrame::Obd2Pid(Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 70 }))
    ));

    // An empty final flush still disconnects the modem.
    state(shutdown.clone());
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(shutdown.clone()));
    poll(25);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Shutdown);
    state(State::IgnitionOn);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::IgnitionOn));

    // Waking while the radio queue is full cancels the unsent disconnect.
    state(shutdown.clone());
    poll(0);
    poll(25);
    state(State::IgnitionOn);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(shutdown.clone()));
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::IgnitionOn));
    poll(25);
    assert!(OUT.is_empty());

    // Start polling the real sampler with a simulated sensor. No placeholder was sent before its first read.
    let mut sensor = board::Temperature;
    let temperature = TemperatureControl::new();
    let mut sampler = pin!(temperature::sample(&mut sensor));
    let mut sample = || assert!(sampler.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    board::READINGS.try_send(-4.25).unwrap();
    sample();
    assert_eq!(temperature.get(), Some(-4.25));
    board::READINGS.try_send(0.25).unwrap();
    poll(999);
    sample();
    assert_eq!(temperature.get(), Some(-4.25));
    poll(1);
    sample();
    assert_eq!(temperature.get(), Some(-2.0));
    for _ in 0..7 {
        board::READINGS.try_send(2.25).unwrap();
        poll(1_000);
        sample();
    }
    // The ninth reading evicts the oldest. Send the mean even without new PIDs.
    assert_eq!(temperature.get(), Some(2.0));
    poll(6_975);
    poll(25);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Temperature(2.0));

    state(State::IgnitionOff);
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(State::IgnitionOff));
    local_refresh.send(());
    poll(0);
    poll(25);
    assert!(OUT.is_empty());
    block_on(local_can.send(speed(0)));
    local_refresh.send(());
    poll(0);
    poll(25);
    // The temperature waits for the PID to leave the full radio queue.
    poll(25);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Obd2Pid(speed(0)));
    poll(0);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Temperature(2.0));

    // A stalled conversion invalidates the mean, then sampling starts a fresh window.
    sample();
    poll(10);
    sample();
    assert_eq!(temperature.get(), None);
    board::READINGS.try_send(-0.25).unwrap();
    poll(1_000);
    sample();
    // Stop with the next conversion in flight. The final flush retains the last valid mean.
    poll(1_000);
    sample();
    assert_eq!(temperature.get(), Some(-0.25));
    state(shutdown.clone());
    poll(0);
    assert_eq!(temperature.get(), Some(-0.25));
    board::READINGS.try_send(0.0).unwrap();
    sample();
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::State(shutdown));
    assert_eq!(temperature.get(), Some(-0.25));
    poll(25);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Temperature(-0.25));
    poll(25);
    assert_eq!(OUT.try_receive().unwrap(), TxFrame::Shutdown);
    poll(60_000);
    sample();
    assert_eq!(temperature.get(), Some(-0.25));
    assert!(OUT.is_empty());
    state(State::IgnitionOn);
    poll(0);
    assert_eq!(temperature.get(), None);
    sample();
    assert_eq!(temperature.get(), Some(0.0));
}
