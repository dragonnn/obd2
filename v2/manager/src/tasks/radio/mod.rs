use byte::{TryRead as _, TryWrite as _};
use defmt::{Debug2Format, info, warn};
use embassy_nrf::{
    pac,
    radio::ieee802154::{Packet, Radio, RadioState},
};
use embassy_time::{Duration, Instant, Timer, with_deadline};
use ieee802154::mac::{
    Address, FooterMode, Frame, FrameContent, FrameSerDesContext, FrameType, FrameVersion, Header, PanId, ShortAddress,
    beacon::{
        Beacon, BeaconOrder, GuaranteedTimeSlotInformation, PendingAddress, SuperframeOrder, SuperframeSpecification,
    },
};
use manager::board::Hfxo;
use types::RxMessage;

const SLEEP_LENGTH: Duration = Duration::from_secs(60);
const SLOT_LENGTH: Duration = Duration::from_secs(60);
const SLOT_PERIOD: Duration = Duration::from_ticks(SLEEP_LENGTH.as_ticks() + SLOT_LENGTH.as_ticks());
const MANAGER_ADDRESS: Address = Address::Short(PanId(0x2222), ShortAddress(0x2222));
const MODEM_BRIDGE_ADDRESS: Address = Address::Short(PanId(0x2223), ShortAddress(0x2223));

#[embassy_executor::task]
pub async fn run(radio: Radio<'static>) {
    ScheduledRadio { radio, packet: Packet::new() }.run().await;
}

struct ScheduledRadio {
    radio: Radio<'static>,
    packet: Packet,
}

impl ScheduledRadio {
    async fn run(mut self) -> ! {
        info!("Radio slot every {} ms, {} ms long", SLOT_PERIOD.as_millis(), SLOT_LENGTH.as_millis());
        let period = SLOT_PERIOD.as_ticks();
        let epoch = Instant::now();
        let mut slot_number = 0;
        loop {
            let start = epoch + Duration::from_ticks(slot_number * period);
            let end = start + SLOT_LENGTH;
            Timer::at(start).await;
            if Instant::now() >= end {
                warn!("Radio slot {} missed", slot_number);
            } else {
                match with_deadline(end, Hfxo::start()).await {
                    Ok(clock) if Instant::now() < end => {
                        info!("Radio slot {} open", slot_number);
                        let beacon_sent = self.send_sync_beacon(slot_number as u32).await;
                        self.receive_until(end).await;
                        self.disable();
                        drop(clock);
                        info!("Radio slot {} closed, sleeping (sync beacon sent = {})", slot_number, beacon_sent);
                    }
                    _ => warn!("Radio slot {} expired during crystal startup", slot_number),
                }
            }
            // Skip elapsed slots so a delay does not shift the schedule.
            slot_number = epoch.elapsed().as_ticks() / period + 1;
        }
    }

    async fn send_sync_beacon(&mut self, slot_number: u32) -> bool {
        // Version followed by little-endian slot number, period in ms, and slot length in ms.
        // The bridge can use the beacon's arrival as its phase reference for future slots.
        let mut payload = [0; 11];
        payload[0] = 1;
        payload[1..5].copy_from_slice(&slot_number.to_le_bytes());
        payload[5..9].copy_from_slice(&(SLOT_PERIOD.as_millis() as u32).to_le_bytes());
        payload[9..11].copy_from_slice(&(SLOT_LENGTH.as_millis() as u16).to_le_bytes());

        let frame = Frame {
            header: Header {
                frame_type: FrameType::Beacon,
                frame_pending: false,
                ack_request: false,
                pan_id_compress: false,
                seq_no_suppress: false,
                ie_present: false,
                version: FrameVersion::Ieee802154_2003,
                seq: slot_number as u8,
                destination: None,
                source: Some(MANAGER_ADDRESS),
                auxiliary_security_header: None,
            },
            content: FrameContent::Beacon(Beacon {
                // The application payload defines the schedule.
                superframe_spec: SuperframeSpecification {
                    beacon_order: BeaconOrder::OnDemand,
                    superframe_order: SuperframeOrder::Inactive,
                    final_cap_slot: 15,
                    battery_life_extension: false,
                    pan_coordinator: true,
                    association_permit: false,
                },
                guaranteed_time_slot_info: GuaranteedTimeSlotInformation::new(),
                pending_address: PendingAddress::new(),
            }),
            payload: &payload,
            footer: [0; 2],
        };

        let mut bytes = [0; Packet::CAPACITY as usize];
        let length = match frame.try_write(&mut bytes, &mut FrameSerDesContext::no_security(FooterMode::None)) {
            Ok(length) => length,
            Err(error) => {
                warn!("Radio beacon encode failed: {:?}", Debug2Format(&error));
                return false;
            }
        };

        self.packet.copy_from_slice(&bytes[..length]);
        if let Err(error) = self.radio.try_send(&mut self.packet).await {
            warn!("Radio beacon send failed: {:?}", error);
            return false;
        }
        true
    }

    async fn receive_until(&mut self, end: Instant) {
        // Match the bridge's UART receive buffer. Fragments belong to this slot.
        let mut message = heapless::Vec::<u8, 1024>::new();
        let mut next_chunk = None;

        while Instant::now() < end {
            match with_deadline(end, self.radio.receive(&mut self.packet)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    warn!("Radio receive failed ({:?})", error);
                    continue;
                }
                Err(_) => break,
            }
            warn!("radio got packet");
            let frame = match Frame::try_read(&self.packet, FooterMode::None) {
                Ok((frame, _)) => frame,
                Err(error) => {
                    warn!("Radio frame parse failed for {} bytes ({:?})", self.packet.len(), Debug2Format(&error));
                    continue;
                }
            };
            warn!("radio got frame: {}", frame);
            let seq = frame.header.seq;
            if frame.header.frame_type != FrameType::Data || frame.header.source != Some(MODEM_BRIDGE_ADDRESS) {
                warn!(
                    "Radio frame {} rejected (type {:?}, source {:?}, expected Data from {:?})",
                    seq, frame.header.frame_type, frame.header.source, MODEM_BRIDGE_ADDRESS
                );
                continue;
            }
            // The bridge uses the destination PAN ID and short address for the chunk count and index.
            let Some(Address::Short(PanId(count), ShortAddress(index))) = frame.header.destination else {
                warn!("Radio frame {} requires a short destination (got {:?})", seq, frame.header.destination);
                continue;
            };
            // The nRF hardware strips the FCS. The bridge's two zero footer bytes are part of its payload.
            let Some((payload, _)) = frame.payload.split_last_chunk::<2>() else {
                warn!("Radio frame {} has no complete bridge footer ({} payload bytes)", seq, frame.payload.len());
                continue;
            };

            if index == 0 {
                message.clear();
            } else if next_chunk != Some((count, index, seq)) {
                warn!(
                    "Radio chunk rejected (count {}, index {}, seq {}, expected {:?} as count, index, seq)",
                    count, index, seq, next_chunk
                );
                continue;
            }
            if index >= count || message.extend_from_slice(payload).is_err() {
                warn!(
                    "Radio chunk index or buffer limit exceeded (seq {}, index {}, count {}, buffered {} bytes, chunk {} bytes, capacity {})",
                    seq,
                    index,
                    count,
                    message.len(),
                    payload.len(),
                    message.capacity()
                );
                next_chunk = None;
                continue;
            }
            if index + 1 < count {
                let expected_seq = seq.wrapping_add(1);
                next_chunk = Some((count, index + 1, expected_seq));
                warn!("Radio awaiting next chunk (count {}, index {}, seq {})", count, index + 1, expected_seq);
                continue;
            }
            next_chunk = None;

            match RxMessage::from_bytes_encrypted(&message) {
                Ok(message) => info!("Radio received {:?}", Debug2Format(&message)),
                Err(error) => warn!("Radio message decode failed: {:?}", Debug2Format(&error)),
            }
        }
    }

    fn disable(&mut self) {
        // Wait for DISABLED before releasing the clock. A cancelled receive
        // can leave the radio in RXIDLE, and a beacon can still be ramping down.
        self.radio.clear_all_interrupts();
        let registers = pac::RADIO;
        registers.shorts().write(|_| {});
        loop {
            let state = registers.state().read().state();
            match state {
                RadioState::Disabled => return,
                RadioState::RxDisable | RadioState::TxDisable => {}
                RadioState::Rx | RadioState::Tx => {
                    registers.tasks_stop().write_value(1);
                    while registers.state().read().state() == state {}
                }
                _ => {
                    registers.tasks_disable().write_value(1);
                    while registers.state().read().state() != RadioState::Disabled {}
                    return;
                }
            }
        }
    }
}
