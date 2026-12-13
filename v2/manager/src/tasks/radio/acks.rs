use core::cell::RefCell;

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    watch::Watch,
};
use embassy_time::Instant;
use types::MessageId;

use super::delivery::MAX_PENDING;

struct RecentAcks {
    entries: [Option<(MessageId, Instant)>; 32],
    next: usize,
}

static RECENT: Mutex<CriticalSectionRawMutex, RefCell<RecentAcks>> =
    Mutex::new(RefCell::new(RecentAcks { entries: [None; 32], next: 0 }));
static CHANGED: Watch<CriticalSectionRawMutex, (), MAX_PENDING> = Watch::new();

pub(super) fn record(id: MessageId) {
    let received_at = Instant::now();
    RECENT.lock(|recent| {
        let recent = &mut *recent.borrow_mut();
        recent.entries[recent.next] = Some((id, received_at));
        recent.next = (recent.next + 1) % recent.entries.len();
    });
    CHANGED.sender().send(());
}

pub(super) fn forget(id: MessageId) {
    RECENT.lock(|recent| {
        for entry in &mut recent.borrow_mut().entries {
            if entry.is_some_and(|(acked, _)| acked == id) {
                *entry = None;
            }
        }
    });
}

pub(super) fn received_at(id: MessageId) -> Option<Instant> {
    // Keep the first receipt time even if a duplicate arrives before the worker runs.
    RECENT.lock(|recent| {
        recent.borrow().entries.iter().flatten().filter_map(|&(acked, at)| (acked == id).then_some(at)).min()
    })
}

pub(super) async fn wait(id: MessageId) -> Instant {
    // Subscribe before checking history so an ACK cannot slip between checking and sleeping.
    let mut changes = CHANGED.receiver().unwrap();
    loop {
        if let Some(at) = received_at(id) {
            return at;
        }
        changes.changed().await;
    }
}
