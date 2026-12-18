#[path = "../../../src/tasks/radio/activity.rs"]
mod activity;

use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use activity::{Indicator, RX, TX};
use embassy_time::{Duration, MockDriver};

// The UART select loop recreates the losing futures on each iteration.
fn poll(indicator: &mut Indicator) -> Poll<bool> {
    pin!(indicator.next()).poll(&mut Context::from_waker(Waker::noop()))
}

#[test]
fn arrows_retrigger_independently_and_start_fresh_after_reconnect() {
    let clock = MockDriver::get();
    clock.reset();
    TX.notify();
    let mut tx = TX.subscribe();
    let mut rx = RX.subscribe();
    assert_eq!(poll(&mut tx), Poll::Pending);
    TX.notify();
    assert_eq!(poll(&mut tx), Poll::Ready(true));
    assert_eq!(poll(&mut rx), Poll::Pending);

    clock.advance(Duration::from_millis(100));
    RX.notify();
    assert_eq!(poll(&mut rx), Poll::Ready(true));
    clock.advance(Duration::from_millis(50));
    TX.notify();
    assert_eq!(poll(&mut tx), Poll::Ready(true));
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut rx_idle = pin!(rx.next());
        let mut tx_idle = pin!(tx.next());
        assert!(rx_idle.as_mut().poll(&mut cx).is_pending());
        assert!(tx_idle.as_mut().poll(&mut cx).is_pending());
        clock.advance(Duration::from_millis(150));
        assert_eq!(rx_idle.as_mut().poll(&mut cx), Poll::Ready(false));
        assert!(tx_idle.as_mut().poll(&mut cx).is_pending());
        clock.advance(Duration::from_millis(50));
        assert_eq!(tx_idle.as_mut().poll(&mut cx), Poll::Ready(false));
    }
    assert_eq!(poll(&mut tx), Poll::Pending);

    RX.notify();
    drop(rx);
    RX.notify();
    assert_eq!(poll(&mut RX.subscribe()), Poll::Pending);
}
