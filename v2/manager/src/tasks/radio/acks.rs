use core::cell::RefCell;

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    watch::Watch,
};
use types::MessageId;

use super::delivery::MAX_PENDING;

struct RecentAcks {
    entries: [Option<MessageId>; 32],
    next: usize,
}

static RECENT: Mutex<CriticalSectionRawMutex, RefCell<RecentAcks>> =
    Mutex::new(RefCell::new(RecentAcks { entries: [None; 32], next: 0 }));
static CHANGED: Watch<CriticalSectionRawMutex, (), MAX_PENDING> = Watch::new();

pub(super) fn record(id: MessageId) {
    RECENT.lock(|recent| {
        let recent = &mut *recent.borrow_mut();
        recent.entries[recent.next] = Some(id);
        recent.next = (recent.next + 1) % recent.entries.len();
    });
    CHANGED.sender().send(());
}

pub(super) fn forget(id: MessageId) {
    RECENT.lock(|recent| {
        for entry in &mut recent.borrow_mut().entries {
            if *entry == Some(id) {
                *entry = None;
            }
        }
    });
}

pub(super) fn contains(id: MessageId) -> bool {
    RECENT.lock(|recent| recent.borrow().entries.contains(&Some(id)))
}

pub(super) async fn wait(id: MessageId) {
    // Subscribe before checking history so an ACK cannot slip between checking and sleeping.
    let mut changes = CHANGED.receiver().unwrap();
    while !contains(id) {
        changes.changed().await;
    }
}
