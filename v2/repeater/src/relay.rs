use core::ops::Deref;

use byte::TryRead;
use heapless::Deque;
use ieee802154::mac::{Address, FooterMode, Frame, FrameType};
use radio::{MANAGER_ADDRESS, MODEM_BRIDGE_ADDRESS, SyncBeacon, SyncReply};

pub struct Queued<T> {
    pub packet: T,
    pub busy_retries: u8,
    beacon_slot: Option<u32>,
}

fn sync_payload(bytes: &[u8]) -> Option<(Address, &[u8])> {
    let (frame, _) = Frame::try_read(bytes, FooterMode::None).ok()?;
    if frame.header.frame_type != FrameType::Beacon {
        return None;
    }
    Some((frame.header.source?, frame.payload.strip_suffix(&[0, 0])?))
}

/// Return the acknowledged slot if an ACK took the place of a queued beacon.
pub fn enqueue<T: Deref<Target = [u8]>, const N: usize>(
    queue: &mut Deque<Queued<T>, N>,
    packet: T,
) -> Result<Option<u32>, ()> {
    let (beacon_slot, ack) = match sync_payload(&packet) {
        Some((MANAGER_ADDRESS, payload)) => (SyncBeacon::decode(payload).map(|b| b.slot), None),
        Some((MODEM_BRIDGE_ADDRESS, payload)) => (None, SyncReply::decode(payload)),
        _ => (None, None),
    };
    let incoming = Queued {
        packet,
        busy_retries: 0,
        beacon_slot,
    };
    if let Some(SyncReply::Ack(slot)) = ack {
        // Use the first matching queue position, even when full. Other slots and
        // data frames keep their order. Match all 32 slot bits, not the MAC seq.
        if let Some(first) = queue.iter_mut().find(|p| p.beacon_slot == Some(slot)) {
            *first = incoming;
            queue.retain(|p| p.beacon_slot != Some(slot));
            return Ok(Some(slot));
        }
    }
    queue.push_back(incoming).map_err(|_| ())?;
    Ok(None)
}
