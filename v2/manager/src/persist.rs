use core::cell::RefCell;

use embassy_sync::blocking_mutex::CriticalSectionMutex;

static TIME: CriticalSectionMutex<RefCell<Option<&'static mut [u8; 8]>>> =
    CriticalSectionMutex::new(RefCell::new(None));

pub fn init() {
    // persistent-buff owns the validity marker. Zero means no GNSS fix yet.
    let buf = persistent_buff::PersistentBuff::take_managed().unwrap().take_validate(|b| b.fill(0));
    // Keep the timestamp at its original offset across firmware updates.
    let time = (&mut buf[1..9]).try_into().unwrap();
    TIME.lock(|slot| *slot.borrow_mut() = Some(time));
}

pub fn restore_time() -> Option<u64> {
    TIME.lock(|slot| {
        let ts = u64::from_le_bytes(*slot.borrow().as_deref()?);
        (ts != 0).then_some(ts)
    })
}

pub fn save_time(ts: u64) {
    TIME.lock(|slot| {
        if let Some(time) = slot.borrow_mut().as_deref_mut() {
            *time = ts.to_le_bytes();
        }
    });
}
