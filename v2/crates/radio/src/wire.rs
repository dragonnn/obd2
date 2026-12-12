use crate::{MANAGER_ADDRESS, REPEATER_ADDRESS};
use byte::TryWrite;
use ieee802154::mac::{
    Address, FooterMode, Frame, FrameContent, FrameSerDesContext, FrameType, FrameVersion, Header,
    PanId, ShortAddress,
};

// The ESP dashboard's footer occupies the hardware FCS slot. The nRF strips
// that FCS on RX and supplies it on TX. Only the reverse data path carries
// two extra zeros, which the dashboard removes before decrypting.
pub(crate) fn dashboard_data(source: Option<Address>, kind: FrameType) -> bool {
    source == Some(MANAGER_ADDRESS) && kind == FrameType::Data
}

pub fn encode_battery_frame(bytes: &mut [u8], seq: u8, voltage_mv: u16) -> byte::Result<usize> {
    encode_frame(
        bytes,
        REPEATER_ADDRESS,
        seq,
        FrameContent::Data,
        Some(Address::Short(PanId(0xffff), ShortAddress::BROADCAST)),
        false,
        &voltage_mv.to_le_bytes(),
    )
}

pub(crate) fn encode_frame(
    bytes: &mut [u8],
    source: Address,
    seq: u8,
    content: FrameContent,
    destination: Option<Address>,
    pending: bool,
    payload: &[u8],
) -> byte::Result<usize> {
    let frame_type = match content {
        FrameContent::Beacon(_) => FrameType::Beacon,
        _ => FrameType::Data,
    };
    let dashboard = dashboard_data(Some(source), frame_type);
    let footer = if dashboard {
        FooterMode::None
    } else {
        FooterMode::Explicit
    };
    Frame {
        header: Header {
            frame_type,
            frame_pending: pending,
            ack_request: dashboard,
            pan_id_compress: false,
            seq_no_suppress: false,
            ie_present: false,
            version: FrameVersion::Ieee802154_2003,
            seq,
            destination,
            source: Some(source),
            auxiliary_security_header: None,
        },
        content,
        payload,
        footer: [0; 2],
    }
    .try_write(bytes, &mut FrameSerDesContext::no_security(footer))
}
