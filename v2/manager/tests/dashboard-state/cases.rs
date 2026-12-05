use super::*;
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use std::sync::{Mutex, MutexGuard};

use crate::board::DashboardPower;
use crate::car::state::{self as car, CarEvent};

static CLOCK_LOCK: Mutex<()> = Mutex::new(());

fn reset_clock() -> MutexGuard<'static, ()> {
    let lock = CLOCK_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    embassy_time::MockDriver::get().reset();
    lock
}

fn ready<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("unexpected asynchronous wait"),
    }
}

fn setup() -> (Dashboard, DashboardPower, RpcSender) {
    let power = DashboardPower::default();
    let rpc = RpcSender::default();
    let mut machine = Dashboard::new_local(DashboardContext::new(power.clone(), rpc.clone()));
    ready(machine.step(Duration::ZERO));
    (machine, power, rpc)
}

fn dispatch(machine: &mut Dashboard, event: DashboardEvent) {
    ready(machine.dispatch(event)).unwrap();
}

fn forward_initial_ignition(machine: &mut Dashboard, event: CarEvent) {
    let requests = Box::leak(Box::new(
        Channel::<CriticalSectionRawMutex, DashboardEvent, QN>::new(),
    ));
    let mut car = car::new_local(DashboardSender::from_channel(requests));
    ready(car.step(Duration::ZERO));
    assert!(requests.is_empty());
    ready(car.dispatch(event)).unwrap();
    dispatch(machine, requests.try_receive().unwrap());
    assert!(requests.is_empty());
}

fn tick(machine: &mut Dashboard, seconds: u64) {
    for _ in 0..seconds {
        embassy_time::MockDriver::get().advance(TimeDuration::from_secs(1));
        let mut next = ready(machine.step(Duration::from_secs(1)));
        // Match run(): process due timers and drain action-emitted events
        // before advancing the clock again.
        while !machine.queue.is_empty() || next == Some(Duration::ZERO) {
            next = ready(machine.step(Duration::ZERO));
        }
        // The local step driver supplies events normally produced by during activities.
        if matches!(
            machine.current_state(),
            DashboardState::MinimumOffTime | DashboardState::Retry
        ) && Instant::now() >= machine.context().power_on_allowed_at
        {
            dispatch(machine, DashboardEvent::OffTimeElapsed);
        }
    }
}

fn online(machine: &mut Dashboard, rpc: &RpcSender) {
    dispatch(machine, DashboardEvent::PowerOn);
    let id = rpc.last::<EchoProbeTopic>();
    dispatch(machine, DashboardEvent::EchoReply { id });
    assert_eq!(machine.current_state(), DashboardState::Online);
}

#[test]
fn boot_requires_a_matching_probe_and_duplicate_power_on_does_not_reboot() {
    let _clock = reset_clock();
    let (mut machine, power, rpc) = setup();
    assert_eq!(machine.current_state(), DashboardState::AwaitPowerRequest);
    assert!(power.0.lock().unwrap().is_empty());
    forward_initial_ignition(&mut machine, CarEvent::IgnitionOn);
    assert_eq!(&*power.0.lock().unwrap(), &[true]);
    assert_eq!(machine.current_state(), DashboardState::Starting);
    let id = rpc.last::<EchoProbeTopic>();
    dispatch(&mut machine, DashboardEvent::EchoReply { id: id + 100 });
    assert_eq!(machine.current_state(), DashboardState::Starting);
    dispatch(&mut machine, DashboardEvent::EchoReply { id });
    assert_eq!(machine.current_state(), DashboardState::Online);
    let changes = power.0.lock().unwrap().len();
    dispatch(&mut machine, DashboardEvent::PowerOn);
    assert_eq!(power.0.lock().unwrap().len(), changes);
}

#[test]
fn initial_ignition_off_clears_retained_power_and_allows_an_immediate_start() {
    let _clock = reset_clock();
    let mut power = DashboardPower::default();
    ready(power.power_on());
    let rpc = RpcSender::default();
    let mut machine = Dashboard::new_local(DashboardContext::new(power.clone(), rpc.clone()));
    ready(machine.step(Duration::ZERO));
    assert_eq!(&*power.0.lock().unwrap(), &[true]);

    forward_initial_ignition(&mut machine, CarEvent::IgnitionOff);
    assert_eq!(machine.current_state(), DashboardState::ReadyToPowerOn);
    assert_eq!(&*power.0.lock().unwrap(), &[true, false]);
    assert_eq!(rpc.count::<ShutdownRequestTopic>(), 0);

    dispatch(&mut machine, DashboardEvent::PowerOff);
    dispatch(&mut machine, DashboardEvent::PowerOn);
    assert_eq!(machine.current_state(), DashboardState::Starting);
    assert_eq!(&*power.0.lock().unwrap(), &[true, false, true]);
}

#[test]
fn boot_timeout_cuts_power_then_retries_with_fresh_ids() {
    let _clock = reset_clock();
    let (mut machine, power, rpc) = setup();
    dispatch(&mut machine, DashboardEvent::PowerOn);
    let old_id = rpc.last::<EchoProbeTopic>();
    tick(&mut machine, 60);
    assert_eq!(machine.current_state(), DashboardState::Retry);
    assert!(!power.is_on());
    let probes = rpc.count::<EchoProbeTopic>();
    tick(&mut machine, MINIMUM_OFF_TIME.as_secs() - 1);
    assert_eq!(machine.current_state(), DashboardState::Retry);
    assert!(!power.is_on());
    assert_eq!(rpc.count::<EchoProbeTopic>(), probes);
    tick(&mut machine, 1);
    assert_eq!(machine.current_state(), DashboardState::Starting);
    assert!(power.is_on());
    assert!(rpc.last::<EchoProbeTopic>() > old_id);
    dispatch(&mut machine, DashboardEvent::EchoReply { id: old_id });
    assert_eq!(machine.current_state(), DashboardState::Starting);
}

#[test]
fn valid_echo_resets_missed_count_and_three_misses_trigger_recovery() {
    let _clock = reset_clock();
    let (mut machine, power, rpc) = setup();
    online(&mut machine, &rpc);
    tick(&mut machine, 2);
    let id = rpc.last::<EchoProbeTopic>();
    dispatch(&mut machine, DashboardEvent::EchoReply { id });
    tick(&mut machine, 1);
    assert_eq!(machine.current_state(), DashboardState::Online);
    tick(&mut machine, 3);
    assert_eq!(machine.current_state(), DashboardState::Retry);
    assert!(!power.is_on());
    let shutdown_requests = rpc.count::<ShutdownRequestTopic>();
    tick(&mut machine, MINIMUM_OFF_TIME.as_secs() - 1);
    let changes = power.0.lock().unwrap().len();
    dispatch(&mut machine, DashboardEvent::PowerOff);
    assert_eq!(machine.current_state(), DashboardState::MinimumOffTime);
    assert_eq!(rpc.count::<ShutdownRequestTopic>(), shutdown_requests);
    tick(&mut machine, 1);
    assert_eq!(machine.current_state(), DashboardState::ReadyToPowerOn);
    assert!(!power.is_on());
    assert_eq!(power.0.lock().unwrap().len(), changes);
}

#[test]
fn shutdown_cuts_power_five_seconds_after_the_third_missed_echo() {
    let _clock = reset_clock();
    let (mut machine, power, rpc) = setup();
    online(&mut machine, &rpc);
    dispatch(&mut machine, DashboardEvent::PowerOff);
    let id = rpc.last::<ShutdownRequestTopic>();
    assert!(power.is_on());
    assert_eq!(machine.current_state(), DashboardState::AwaitShutdownAck);
    dispatch(&mut machine, DashboardEvent::ShutdownAck { id: id + 1 });
    assert_eq!(machine.current_state(), DashboardState::AwaitShutdownAck);
    tick(&mut machine, 3);
    assert!(power.is_on(), "silence before ACK must not cut power early");
    assert_eq!(rpc.last::<ShutdownRequestTopic>(), id);
    dispatch(&mut machine, DashboardEvent::ShutdownAck { id });
    assert_eq!(machine.current_state(), DashboardState::PingUntilSilent);
    tick(&mut machine, 2);
    assert!(power.is_on());
    dispatch(&mut machine, DashboardEvent::ShutdownAck { id });
    tick(&mut machine, 1);
    assert_eq!(machine.current_state(), DashboardState::WaitBeforePowerOff);
    let probes = rpc.count::<EchoProbeTopic>();
    tick(&mut machine, 4);
    assert_eq!(machine.current_state(), DashboardState::WaitBeforePowerOff);
    assert!(power.is_on());
    tick(&mut machine, 1);
    assert_eq!(machine.current_state(), DashboardState::MinimumOffTime);
    assert!(!power.is_on());
    assert_eq!(rpc.count::<EchoProbeTopic>(), probes);
    tick(&mut machine, 8);
    assert_eq!(machine.current_state(), DashboardState::ReadyToPowerOn);
    assert!(!power.is_on());
}

#[test]
fn power_on_during_shutdown_waits_for_the_minimum_off_time() {
    let _clock = reset_clock();
    let (mut machine, power, rpc) = setup();
    online(&mut machine, &rpc);
    dispatch(&mut machine, DashboardEvent::PowerOff);
    let id = rpc.last::<ShutdownRequestTopic>();
    dispatch(&mut machine, DashboardEvent::PowerOn);
    assert_eq!(machine.current_state(), DashboardState::AwaitShutdownAck);
    dispatch(&mut machine, DashboardEvent::ShutdownAck { id });
    let changes = power.0.lock().unwrap().len();
    tick(&mut machine, 3);
    assert_eq!(machine.current_state(), DashboardState::WaitBeforePowerOff);
    dispatch(&mut machine, DashboardEvent::PowerOn);
    tick(&mut machine, 4);
    assert_eq!(power.0.lock().unwrap().len(), changes);
    tick(&mut machine, 1);
    assert_eq!(machine.current_state(), DashboardState::MinimumOffTime);
    assert!(!power.is_on());
    tick(&mut machine, MINIMUM_OFF_TIME.as_secs() - 1);
    assert!(!power.is_on());
    tick(&mut machine, 1);
    assert_eq!(machine.current_state(), DashboardState::Starting);
    assert!(power.is_on());
    assert_eq!(&power.0.lock().unwrap()[changes..], &[false, true]);
}

#[test]
fn ignition_off_during_minimum_off_time_cancels_the_pending_start() {
    let _clock = reset_clock();
    let (mut machine, power, rpc) = setup();
    online(&mut machine, &rpc);
    dispatch(&mut machine, DashboardEvent::PowerOff);
    let id = rpc.last::<ShutdownRequestTopic>();
    dispatch(&mut machine, DashboardEvent::ShutdownAck { id });
    tick(&mut machine, 8);
    assert_eq!(machine.current_state(), DashboardState::MinimumOffTime);
    dispatch(&mut machine, DashboardEvent::PowerOn);
    assert!(!power.is_on());
    tick(&mut machine, MINIMUM_OFF_TIME.as_secs() - 1);
    dispatch(&mut machine, DashboardEvent::PowerOff);
    tick(&mut machine, 1);
    assert_eq!(machine.current_state(), DashboardState::ReadyToPowerOn);
    assert!(!power.is_on());
}

fn check_absolute_shutdown_deadline(ack_at_secs: Option<u64>, power_on_pending: bool) {
    let latch_time = TimeDuration::from_millis(15);
    let power = DashboardPower(Default::default(), Some(latch_time));
    let rpc = RpcSender::default();
    let channel = Box::leak(Box::new(
        Channel::<CriticalSectionRawMutex, DashboardEvent, QN>::new(),
    ));
    let mut machine = Dashboard::new(DashboardContext::new(power.clone(), rpc.clone()), channel);
    let mut running = pin!(machine.run());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(running.as_mut().poll(&mut cx).is_pending());
    assert!(power.0.lock().unwrap().is_empty());
    channel.try_send(DashboardEvent::PowerOn).unwrap();
    assert!(running.as_mut().poll(&mut cx).is_pending());
    assert_eq!(&*power.0.lock().unwrap(), &[true]);
    channel.try_send(DashboardEvent::PowerOff).unwrap();
    assert!(running.as_mut().poll(&mut cx).is_pending());
    let id = rpc.last::<ShutdownRequestTopic>();
    for seconds in 1..=29 {
        embassy_time::MockDriver::get().advance(TimeDuration::from_secs(1));
        channel.try_send(DashboardEvent::PowerOff).unwrap();
        channel.try_send(DashboardEvent::EchoReply { id: 0 }).unwrap();
        assert!(running.as_mut().poll(&mut cx).is_pending());
        assert!(power.is_on());
        if ack_at_secs == Some(seconds) {
            channel.try_send(DashboardEvent::ShutdownAck { id }).unwrap();
            assert!(running.as_mut().poll(&mut cx).is_pending());
        }
    }
    if power_on_pending {
        channel.try_send(DashboardEvent::PowerOn).unwrap();
        assert!(running.as_mut().poll(&mut cx).is_pending());
    }
    embassy_time::MockDriver::get().advance(TimeDuration::from_millis(979));
    assert!(running.as_mut().poll(&mut cx).is_pending());
    assert!(power.is_on());
    let changes = power.0.lock().unwrap().len();
    embassy_time::MockDriver::get().advance(TimeDuration::from_millis(1));
    assert!(running.as_mut().poll(&mut cx).is_pending());
    assert!(power.is_on());
    embassy_time::MockDriver::get().advance(latch_time);
    assert!(running.as_mut().poll(&mut cx).is_pending());
    assert_eq!(&power.0.lock().unwrap()[changes..], &[false]);
    embassy_time::MockDriver::get().advance(MINIMUM_OFF_TIME - TimeDuration::from_millis(1));
    assert!(running.as_mut().poll(&mut cx).is_pending());
    assert!(!power.is_on());
    embassy_time::MockDriver::get().advance(TimeDuration::from_millis(1));
    assert!(running.as_mut().poll(&mut cx).is_pending());
    assert_eq!(power.is_on(), power_on_pending);
}

#[test]
fn absolute_shutdown_deadline_survives_duplicates_and_late_ack() {
    let _clock = reset_clock();
    check_absolute_shutdown_deadline(Some(29), false);
}

#[test]
fn absolute_shutdown_deadline_can_end_the_five_second_delay_early() {
    let _clock = reset_clock();
    check_absolute_shutdown_deadline(Some(26), false);
}

#[test]
fn absolute_shutdown_deadline_cuts_power_without_any_ack() {
    let _clock = reset_clock();
    check_absolute_shutdown_deadline(None, false);
}

#[test]
fn deferred_power_on_waits_for_the_minimum_off_time_after_the_deadline_cut() {
    let _clock = reset_clock();
    check_absolute_shutdown_deadline(None, true);
}
