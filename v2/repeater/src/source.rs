use byte::TryRead;
use ieee802154::mac::{FrameType, Header};
use radio::{MANAGER_ADDRESS, MODEM_BRIDGE_ADDRESS};

#[derive(Debug)]
pub enum Source {
    Manager,
    Dashboard,
    ModemBridge,
    Unknown,
}

impl Source {
    pub fn from_mac_header(packet: &[u8]) -> Self {
        let Ok((header, _)) = Header::try_read(packet, ()) else {
            return Self::Unknown;
        };

        match (header.frame_type, header.source) {
            (FrameType::Beacon, Some(MANAGER_ADDRESS)) => Self::Manager,
            // Manager and legacy dashboard intentionally use identical data frames.
            (FrameType::Data, Some(MANAGER_ADDRESS)) => Self::Dashboard,
            (_, Some(MODEM_BRIDGE_ADDRESS)) => Self::ModemBridge,
            _ => Self::Unknown,
        }
    }
}
