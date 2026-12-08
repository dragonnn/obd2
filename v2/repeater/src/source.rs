use byte::TryRead;
use ieee802154::mac::{Address, FrameType, Header, PanId, ShortAddress};

// Match the source addresses used by ../manager and ../bridge.
const MANAGER_ADDRESS: Address = Address::Short(PanId(0x2222), ShortAddress(0x2222));
const MODEM_BRIDGE_ADDRESS: Address = Address::Short(PanId(0x2223), ShortAddress(0x2223));

#[derive(Debug)]
pub enum Source {
    Manager,
    ModemBridge,
    Unknown,
}

impl Source {
    pub fn from_mac_header(packet: &[u8]) -> Self {
        let Ok((header, _)) = Header::try_read(packet, ()) else {
            return Self::Unknown;
        };

        match (header.frame_type, header.source) {
            // The legacy dashboard uses the same address for Data frames.
            (FrameType::Beacon, Some(MANAGER_ADDRESS)) => Self::Manager,
            (_, Some(MODEM_BRIDGE_ADDRESS)) => Self::ModemBridge,
            _ => Self::Unknown,
        }
    }
}
