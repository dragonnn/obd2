use byte::TryRead as _;
use defmt::{Debug2Format, info, warn};
use embassy_nrf::radio::ieee802154::{Packet, Radio};
use ieee802154::mac::{Address, FooterMode, Frame, FrameType, PanId, ShortAddress};
use types::RxMessage;

const MODEM_BRIDGE_ADDRESS: Address = Address::Short(PanId(0x2223), ShortAddress(0x2223));

#[embassy_executor::task]
pub async fn run(mut radio: Radio<'static>) {
    let mut packet = Packet::new();
    // Match the bridge's UART receive buffer.
    let mut message = heapless::Vec::<u8, 1024>::new();
    let mut next_chunk = None;

    loop {
        if radio.receive(&mut packet).await.is_err() {
            continue;
        }
        let Ok((frame, _)) = Frame::try_read(&packet, FooterMode::None) else {
            continue;
        };
        if frame.header.frame_type != FrameType::Data || frame.header.source != Some(MODEM_BRIDGE_ADDRESS) {
            continue;
        }
        // The bridge uses the destination PAN ID and short address for the chunk count and index.
        let Some(Address::Short(PanId(count), ShortAddress(index))) = frame.header.destination else {
            continue;
        };
        // The nRF hardware strips the FCS. The bridge's two zero footer bytes are part of its payload.
        let Some((payload, _)) = frame.payload.split_last_chunk::<2>() else {
            continue;
        };

        if index == 0 {
            message.clear();
        } else if next_chunk != Some((count, index, frame.header.seq)) {
            continue;
        }
        if index >= count || message.extend_from_slice(payload).is_err() {
            next_chunk = None;
            continue;
        }
        if index + 1 < count {
            next_chunk = Some((count, index + 1, frame.header.seq.wrapping_add(1)));
            continue;
        }
        next_chunk = None;

        match RxMessage::from_bytes_encrypted(&message) {
            Ok(message) => info!("Radio received {:?}", Debug2Format(&message)),
            Err(error) => warn!("Radio message decode failed: {:?}", Debug2Format(&error)),
        }
    }
}
