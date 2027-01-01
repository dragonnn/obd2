#![cfg(test)]
static LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
macro_rules! info {
    ($($args:tt)*) => { crate::LOG.lock().unwrap().push(format!($($args)*)) };
}
macro_rules! warn {
    ($fmt:literal, defmt::Debug2Format(&$error:ident)) => { eprintln!($fmt, $error) };
    ($($args:tt)*) => { eprintln!($($args)*) };
}

#[path = "../../src/tasks/radio/acks.rs"]
mod acks;
#[path = "../../src/tasks/radio/delivery.rs"]
mod delivery;

use core::{
    future::Future,
    pin::pin,
    task::{Context, Waker},
};

use delivery::{TX_PACKETS, sender};
use embassy_time::{Duration, Instant, MockDriver};
use radio::TRAFFIC_LISTEN;
use types::{MessageId, State, TxFrame, TxMessage};

fn decode(attempt: &delivery::Attempt) -> TxMessage {
    TxMessage::from_bytes_encrypted(&attempt.bytes).unwrap()
}

// One simulated radio session shares the firmware's static channels and mock clock.
#[test]
fn delivery_session() {
    let clock = MockDriver::get();
    clock.reset();
    let mut task = pin!(delivery::run());
    let mut poll = || assert!(task.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    sender().try_send(TxFrame::State(State::IgnitionOn)).unwrap();
    sender().try_send(TxFrame::Temperature(20.0)).unwrap();
    poll();
    let remote = TX_PACKETS.try_receive().unwrap();
    let local = TX_PACKETS.try_receive().unwrap();
    assert!(decode(&remote).needs_ack());
    assert!(!decode(&local).needs_ack());

    // Waiting for a slot cannot consume a retry.
    clock.advance(Duration::from_secs(30));
    poll();
    assert!(TX_PACKETS.is_empty());
    // A previous boot may have used this ID before our first transmission.
    acks::record(decode(&remote).id);
    let mut traffic_until = Instant::now();
    remote.sent(&mut traffic_until);
    assert_eq!(traffic_until, Instant::now() + Duration::from_secs(45));
    local.sent(&mut traffic_until);
    assert_eq!(traffic_until, Instant::now() + Duration::from_secs(45));
    poll();
    clock.advance(Duration::from_millis(499));
    acks::record(MessageId::Modem(*decode(&local).id));
    poll();
    assert!(TX_PACKETS.is_empty());
    clock.advance(Duration::from_millis(1));
    poll();
    let retry = TX_PACKETS.try_receive().unwrap();
    assert_eq!(retry.bytes, local.bytes);
    assert!(!retry.cancel_if_acked());
    acks::record(decode(&local).id);
    assert!(retry.cancel_if_acked());
    poll();
    assert!(LOG.lock().unwrap().last().unwrap().ends_with("attempts=1 last=500 ms total=500 ms"));

    clock.advance(Duration::from_millis(34499));
    poll();
    assert!(TX_PACKETS.is_empty());
    clock.advance(Duration::from_millis(1));
    for _ in 2..=5 {
        poll();
        let retry = TX_PACKETS.try_receive().unwrap();
        assert_eq!(retry.bytes, remote.bytes);
        assert!(!retry.cancel_if_acked());
        retry.sent(&mut traffic_until);
        assert_eq!(traffic_until, Instant::now() + Duration::from_secs(45));
        poll();
        clock.advance(Duration::from_secs(35));
    }
    poll();
    assert!(TX_PACKETS.is_empty());

    // A standalone local attempt keeps RX awake for 500 ms plus the tail.
    clock.advance(Duration::from_secs(30));
    sender().try_send(TxFrame::Temperature(21.0)).unwrap();
    poll();
    let local = TX_PACKETS.try_receive().unwrap();
    assert!(!decode(&local).needs_ack());
    local.sent(&mut traffic_until);
    assert_eq!(traffic_until, Instant::now() + Duration::from_millis(10500));
    acks::record(decode(&local).id);
    poll();

    // Exercise all workers. One ACK arrives before the waiter polls, the rest
    // arrive out of order in one burst with a duplicate and one missing ID.
    for _ in 0..8 {
        sender().try_send(TxFrame::State(State::IgnitionOff)).unwrap();
    }
    poll();
    let attempts: [_; 8] = core::array::from_fn(|_| TX_PACKETS.try_receive().unwrap());
    for attempt in &attempts {
        attempt.sent(&mut traffic_until);
    }
    acks::record(decode(&attempts[0]).id);
    poll();
    for index in [7, 5, 2, 6, 5, 1, 4] {
        acks::record(decode(&attempts[index]).id);
    }
    poll();
    clock.advance(Duration::from_secs(35));
    poll();
    let last = TX_PACKETS.try_receive().unwrap();
    assert_eq!(last.bytes, attempts[3].bytes);
    assert!(TX_PACKETS.is_empty());
    last.sent(&mut traffic_until);
    poll();
    acks::record(decode(&last).id);
    poll();
    clock.advance(Duration::from_secs(5));
    poll();
    assert!(TX_PACKETS.is_empty());

    for i in 0..33 {
        acks::record(MessageId::Modem(i));
    }
    assert!(acks::received_at(MessageId::Modem(0)).is_none());
    assert!(acks::received_at(MessageId::Modem(1)).is_some());
    assert!(acks::received_at(MessageId::Modem(32)).is_some());

    // A queued PID must leave the receiver available for the state ACK during the gap.
    sender().try_send(TxFrame::State(State::Shutdown(core::time::Duration::from_secs(300)))).unwrap();
    sender().try_send(TxFrame::Obd2Pid(types::Pid::IcuPid(Default::default()))).unwrap();
    poll();
    let state = TX_PACKETS.try_receive().unwrap();
    let next = state.sent(&mut traffic_until);
    let mut ready = pin!(delivery::wait_for_data(next, false));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(ready.as_mut().poll(&mut cx).is_pending());
    clock.advance(Duration::from_millis(12));
    acks::record(decode(&state).id);
    clock.advance(Duration::from_millis(27));
    acks::record(decode(&state).id);
    poll();
    assert!(LOG.lock().unwrap().last().unwrap().ends_with("kind=Shutdown attempts=1 last=12 ms total=12 ms"));
    assert!(ready.as_mut().poll(&mut cx).is_pending());
    clock.advance(Duration::from_millis(1));
    assert!(ready.as_mut().poll(&mut cx).is_ready());
    let pid = TX_PACKETS.try_receive().unwrap();
    pid.sent(&mut traffic_until);
    poll();
    assert!(LOG.lock().unwrap().last().unwrap().ends_with("kind=IcuPid remote=false attempt=1"));

    clock.advance(Duration::from_millis(500));
    poll();
    let retry = TX_PACKETS.try_receive().unwrap();
    assert_eq!(retry.bytes, pid.bytes);
    let next = retry.sent(&mut traffic_until);
    assert_eq!(next, Instant::now() + Duration::from_millis(40));
    clock.advance(Duration::from_millis(17));
    acks::record(decode(&pid).id);
    poll();
    assert!(LOG.lock().unwrap().last().unwrap().ends_with("kind=IcuPid attempts=2 last=17 ms total=517 ms"));

    // Custom replies must survive a full telemetry queue and keep the original request ID.
    for _ in 0..delivery::MAX_PENDING {
        sender().try_send(TxFrame::Temperature(20.0)).unwrap();
    }
    let response = types::Obd2Frame { pid: 0x7df, data: vec![3, 0x41, 13, 42, 0, 0, 0, 0] };
    delivery::obd2_response_sender().send(response.clone());
    poll();
    let reply = decode(&TX_PACKETS.try_receive().unwrap());
    assert!(matches!(reply.frame, TxFrame::Obd2Frame(frame) if frame == response));
}

mod sync_tests;
