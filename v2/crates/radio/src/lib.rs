#![no_std]

//! Shared IEEE 802.15.4 framing, scheduling and nRF52840 radio driver.

use embassy_time::Duration;
use ieee802154::mac::{Address, PanId, ShortAddress};
use serde::{Deserialize, Serialize};

mod sync_search;
pub use sync_search::{PeriodicSlots, SearchEvent, SyncSearch, Window};

pub const SLEEP_LENGTH: Duration = Duration::from_secs(10);
pub const SLOT_LENGTH: Duration = Duration::from_secs(1);
pub const SLOT_PERIOD: Duration =
    Duration::from_ticks(SLEEP_LENGTH.as_ticks() + SLOT_LENGTH.as_ticks());
/// Consecutive missed slots before either synchronized peer resumes discovery.
pub const SYNC_MISSED_SLOTS: u32 = 2;
pub const SYNC_SEARCH_INTERVAL: Duration = Duration::from_secs(120);
pub const SYNC_GUARD: Duration = Duration::from_millis(50);
pub const TRAFFIC_LISTEN: Duration = Duration::from_secs(10);
pub const SYNC_PROBE_INTERVAL: Duration = Duration::from_secs(1);

pub const MANAGER_ADDRESS: Address = Address::Short(PanId(0x2222), ShortAddress(0x2222));
pub const MODEM_BRIDGE_ADDRESS: Address = Address::Short(PanId(0x2223), ShortAddress(0x2223));
pub const REPEATER_ADDRESS: Address = Address::Short(PanId(0x2224), ShortAddress(0x2224));

const DISCOVERY_VERSION: u8 = 2;

/// A manager beacon sent at a slot boundary or during discovery between slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBeacon {
    pub slot: u32,
    pub period_ms: u32,
    pub length_ms: u16,
    pub until_next_slot_ms: Option<u32>,
}

impl SyncBeacon {
    // Two u32 varints, one u16 varint, and an Option<u32>.
    pub const MAX_LEN: usize = 5 + 5 + 3 + 1 + 5;

    pub fn encode(self, bytes: &mut [u8; Self::MAX_LEN]) -> postcard::Result<&[u8]> {
        Ok(postcard::to_slice(&self, bytes)?)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (beacon, []): (Self, _) = postcard::take_from_bytes(bytes).ok()? else {
            return None;
        };
        if beacon.length_ms == 0
            || u32::from(beacon.length_ms) > beacon.period_ms
            || beacon
                .until_next_slot_ms
                .is_some_and(|delay| delay > beacon.period_ms)
        {
            return None;
        }
        Some(beacon)
    }
}

/// A bridge request for the schedule or confirmation that it received a beacon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncReply {
    Probe,
    Ack(u32),
}

impl SyncReply {
    pub const MAX_LEN: usize = 5;

    pub fn encode(self, bytes: &mut [u8; Self::MAX_LEN]) -> &[u8] {
        bytes[0] = DISCOVERY_VERSION;
        match self {
            Self::Probe => &bytes[..1],
            Self::Ack(slot) => {
                bytes[1..5].copy_from_slice(&slot.to_le_bytes());
                bytes
            }
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [DISCOVERY_VERSION] => Some(Self::Probe),
            [DISCOVERY_VERSION, slot @ ..] => {
                Some(Self::Ack(u32::from_le_bytes(slot.try_into().ok()?)))
            }
            _ => None,
        }
    }
}

mod wire;
pub use wire::encode_battery_frame;
pub const CHANNEL: u8 = 15;
pub const TX_POWER_DBM: i8 = 8;

#[cfg(feature = "nrf52840")]
mod driver;
#[cfg(feature = "nrf52840")]
mod hfxo;
#[cfg(any(feature = "nrf52840", test))]
mod link;
#[cfg(feature = "nrf52840")]
pub use {
    driver::RadioDriver,
    hfxo::Hfxo,
    link::{Incoming, SendProgress},
};
