#[allow(dead_code)]
#[path = "../../src/tasks/radio/bridge_sync.rs"]
mod bridge_sync;
#[path = "../../../bridge/src/radio/modem_tx.rs"]
mod modem_tx;
#[allow(dead_code)]
#[path = "../../../bridge/src/radio/schedule.rs"]
mod schedule;

use bridge_sync::{BridgeSync, RadioState};
use embassy_time::{Duration, Instant};
use modem_tx::ModemTx;
use radio::{SLOT_LENGTH, SLOT_PERIOD, SYNC_GUARD, SearchEvent, SyncBeacon};
use schedule::{Listen, Schedule};

#[test]
fn bridge_retains_the_whole_modem_packet_for_two_retries() {
    let bytes = [0x5a; 237]; // spans multiple radio fragments
    let mut packet = ModemTx::<1024>::new(heapless::Vec::from_slice(&bytes).unwrap());
    let mut now = Instant::from_secs(30);
    assert!(packet.retry_at <= now);
    assert_eq!(packet.attempt(), 1);
    for (attempt, delay_ms) in [(2, 5), (3, 10)] {
        assert!(packet.schedule_retry(now));
        assert_eq!(packet.attempt(), attempt);
        assert_eq!(packet.retry_at, now + Duration::from_millis(delay_ms));
        assert_eq!(packet.bytes.as_slice(), bytes);
        now = packet.retry_at + Duration::from_millis(3);
    }
    assert!(!packet.schedule_retry(now));
    assert!(ModemTx::<1024>::new(heapless::Vec::new()).retry_at <= now);
}

#[test]
fn both_peers_tolerate_one_miss_and_reset_on_success() {
    let start = Instant::from_secs(30);
    let mut manager = BridgeSync::new(start);
    let mut bridge = Schedule::new(start);
    assert!(manager.active(start));
    assert_eq!(bridge.search_window(start).0, start);

    // Recover after a single miss, then miss two slots across the wire counter wrap.
    for (time, slot) in [(start, u32::MAX - 2), (start + SLOT_PERIOD * 2, u32::MAX)] {
        let beacon = SyncBeacon {
            slot,
            period_ms: SLOT_PERIOD.as_millis() as u32,
            length_ms: SLOT_LENGTH.as_millis() as u16,
            until_next_slot_ms: None,
        };
        manager.expect(slot, time + SLOT_LENGTH);
        assert!(manager.confirm(slot));
        assert_eq!(bridge.synchronize(time, beacon), Some(slot));
        bridge.sync_ack_sent(time, false);
        assert_eq!(manager.update(time + SLOT_LENGTH), None);

        let first_end = time + SLOT_PERIOD + SLOT_LENGTH;
        manager.expect(slot.wrapping_add(1), first_end);
        assert_eq!(manager.update(first_end), None);
        assert_eq!(manager.state(), RadioState::Synced);
        let guard = time + SLOT_PERIOD * 2 - SYNC_GUARD;
        assert_eq!(bridge.listen(first_end), Listen::SleepUntil(guard));
        assert_eq!(bridge.next_probe(first_end, first_end), first_end + SLOT_PERIOD);
        assert_eq!(bridge.listen(guard), Listen::Until(first_end + SLOT_PERIOD));
    }

    let end = start + SLOT_PERIOD * 4 + SLOT_LENGTH;
    manager.expect(1, end);
    assert_eq!(manager.update(end - Duration::from_ticks(1)), None);
    assert_eq!(manager.update(end), Some(SearchEvent::MissedAck { slot: 1, last_confirmed: u32::MAX }));
    assert_eq!(manager.state(), RadioState::Searching);
    let (search_start, search_end, missed) = bridge.search_window(end);
    assert_eq!((search_start, missed), (end, Some(1)));
    assert_eq!(bridge.listen(end), Listen::Until(search_end));
}
