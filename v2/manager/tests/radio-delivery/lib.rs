#![cfg(test)]
macro_rules! info {
    ($($args:tt)*) => {};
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
    assert_eq!(traffic_until, Instant::now() + Duration::from_secs(25));
    local.sent(&mut traffic_until);
    assert_eq!(traffic_until, Instant::now() + Duration::from_secs(25));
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

    clock.advance(Duration::from_millis(14499));
    poll();
    assert!(TX_PACKETS.is_empty());
    clock.advance(Duration::from_millis(1));
    for _ in 2..=5 {
        poll();
        let retry = TX_PACKETS.try_receive().unwrap();
        assert_eq!(retry.bytes, remote.bytes);
        assert!(!retry.cancel_if_acked());
        retry.sent(&mut traffic_until);
        assert_eq!(traffic_until, Instant::now() + Duration::from_secs(25));
        poll();
        clock.advance(Duration::from_secs(15));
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
    clock.advance(Duration::from_secs(15));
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
    assert!(!acks::contains(MessageId::Modem(0)));
    assert!(acks::contains(MessageId::Modem(1)));
    assert!(acks::contains(MessageId::Modem(32)));
}

mod sync_tests;
