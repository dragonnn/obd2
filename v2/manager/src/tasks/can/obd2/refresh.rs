//! Completed OBD2 polling cycles from local CAN and the dashboard UART.

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, watch};

const MAX_SUBSCRIBERS: usize = 8;
static OBD2_PIDS_REFRESHED: watch::Watch<CriticalSectionRawMutex, (), MAX_SUBSCRIBERS> = watch::Watch::new();

pub type Obd2RefreshReceiver = watch::Receiver<'static, CriticalSectionRawMutex, (), MAX_SUBSCRIBERS>;

pub fn notify_obd2_pids_refreshed() {
    OBD2_PIDS_REFRESHED.sender().send(());
}

/// Each task observes future refreshes independently. Multiple unread refreshes coalesce.
pub fn subscribe_to_obd2_refreshes() -> Obd2RefreshReceiver {
    let mut receiver = OBD2_PIDS_REFRESHED.receiver().expect("OBD2 refresh subscriber limit reached");
    receiver.try_changed();
    receiver
}
