use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, pubsub::PubSubChannel};
use embassy_time::Timer;
use types::RxFrame;

use crate::{
    board::Modem,
    tasks::{battery, uarte},
};

static DBM_CHANNEL: PubSubChannel<CriticalSectionRawMutex, Option<i16>, 16, 1, 16> = PubSubChannel::new();

#[embassy_executor::task]
pub async fn task(modem: Modem) {
    let dbm_pub = DBM_CHANNEL.publisher().unwrap();
    let radio = super::link::rx_channel_pub();

    loop {
        let dbm = if super::link::connected() { modem.dbm().await.unwrap_or(None) } else { None };
        dbm_pub.publish(dbm).await;

        // The dashboard is powered with ignition. Avoid keeping the radio awake while parked.
        if matches!(uarte::current_state().await, types::State::IgnitionOn) {
            let signal = types::Modem::Signal(dbm.map(i16::unsigned_abs));
            radio.publish_immediate(RxFrame::Modem(signal).into());
            let battery = battery::State::get().await;
            radio.publish_immediate(RxFrame::Modem(battery.into()).into());
        }
        Timer::after_secs(5).await;
    }
}

pub fn dbm_channel_sub() -> embassy_sync::pubsub::Subscriber<'static, CriticalSectionRawMutex, Option<i16>, 16, 1, 16> {
    DBM_CHANNEL.subscriber().unwrap()
}
