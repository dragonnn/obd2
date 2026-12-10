mod bridge_sync;

use ::radio::{
    MANAGER_ADDRESS, MODEM_BRIDGE_ADDRESS, REPEATER_ADDRESS, SLOT_LENGTH, SLOT_PERIOD, SYNC_GUARD, SYNC_PROBE_INTERVAL,
    SearchEvent, SyncBeacon, SyncReply, TRAFFIC_LISTEN,
};
pub use bridge_sync::RadioState;
use bridge_sync::{BridgeSync, SEARCH_LENGTH};
use byte::{TryRead as _, TryWrite as _};
use defmt::{Debug2Format, debug, info, warn};
use embassy_futures::select::{Either3, select3};
use embassy_nrf::{
    pac,
    radio::{
        Error as RadioError,
        ieee802154::{Packet, Radio, RadioState as PeripheralRadioState},
    },
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Instant, Timer, with_deadline};
use ieee802154::mac::{
    Address, FooterMode, Frame, FrameContent, FrameSerDesContext, FrameType, FrameVersion, Header, PanId, ShortAddress,
    beacon::{
        Beacon, BeaconOrder, GuaranteedTimeSlotInformation, PendingAddress, SuperframeOrder, SuperframeSpecification,
    },
};
use manager::board::Hfxo;
use types::{RxMessage, TxMessage};

use crate::prelude::{EinkEvent, EinkSender, eink_event_sender};

const SEND_RETRY_DELAY: Duration = Duration::from_millis(2);
const TX_CHUNK_SIZE: usize = 100;
// The bridge reassembles messages in a 512-byte buffer before forwarding them to the modem.
const TX_MESSAGE_CAPACITY: usize = 512;

/// Application messages for the bridge, sent after it acknowledges the pending beacon.
pub(crate) static TX_PACKETS: Channel<CriticalSectionRawMutex, TxMessage, 8> = Channel::new();
/// Application messages decoded from the bridge.
pub(crate) static RX_PACKETS: Channel<CriticalSectionRawMutex, RxMessage, 8> = Channel::new();

struct PendingMessage {
    bytes: heapless::Vec<u8, TX_MESSAGE_CAPACITY>,
    next_chunk: usize,
}

impl PendingMessage {
    fn dequeue() -> Option<Self> {
        let message = TX_PACKETS.try_receive().ok()?;
        let bytes = match message.to_vec_encrypted() {
            Ok(bytes) => bytes,
            Err(error) => {
                warn!("Radio message encode failed: {:?}", Debug2Format(&error));
                return None;
            }
        };
        let Ok(buffer) = heapless::Vec::from_slice(&bytes) else {
            warn!("Radio message exceeds bridge capacity ({} bytes)", bytes.len());
            return None;
        };
        Some(Self { bytes: buffer, next_chunk: 0 })
    }
}

enum Received {
    Sync { reply: SyncReply, pending: bool },
    BridgeData,
}

struct ConfirmedSlot {
    number: u32,
    active_since: Instant,
}

impl ConfirmedSlot {
    fn log(self, end: Instant) {
        info!(
            "Bridge confirmed radio sync in slot {} (active {} ms)",
            self.number,
            end.saturating_duration_since(self.active_since).as_millis()
        );
    }
}

fn slot_start(epoch: Instant, slot: u64) -> Instant {
    epoch + Duration::from_ticks(slot * SLOT_PERIOD.as_ticks())
}

#[embassy_executor::task]
pub async fn run(radio: Radio<'static>) {
    ScheduledRadio {
        radio,
        eink_event_sender: eink_event_sender(),
        packet: Packet::new(),
        message: heapless::Vec::new(),
        next_chunk: None,
        pending_message: None,
        tx_sequence: 0,
        advertised_pending: None,
    }
    .run()
    .await;
}

struct ScheduledRadio {
    radio: Radio<'static>,
    eink_event_sender: EinkSender,
    packet: Packet,
    message: heapless::Vec<u8, 1024>,
    next_chunk: Option<(u16, u16, u8)>,
    pending_message: Option<PendingMessage>,
    tx_sequence: u8,
    advertised_pending: Option<u32>,
}

impl ScheduledRadio {
    async fn run(mut self) -> ! {
        info!("Radio slot every {} ms, {} ms long", SLOT_PERIOD.as_millis(), SLOT_LENGTH.as_millis());
        let epoch = Instant::now();
        let mut search = BridgeSync::new(epoch);
        info!("Radio SYNC_SEARCH started at boot for up to {} ms", SEARCH_LENGTH.as_millis());
        let mut next_slot = 0;
        let mut slot_end = epoch;
        let mut traffic_until = epoch;
        let mut send_until = epoch;
        let mut next_probe = epoch;
        let mut retry_send_at = epoch;
        let mut clock = None;
        let mut active_since = epoch;
        let mut confirmed_slot: Option<ConfirmedSlot> = None;

        loop {
            let now = Instant::now();
            let search_event = search.update(now);
            match search_event {
                Some(SearchEvent::MissedAck { slot, last_confirmed }) => warn!(
                    "Radio sync lost after missing bridge ACK for slot {} (last confirmed slot {}). Entering SYNC_SEARCH for up to {} ms",
                    slot,
                    last_confirmed,
                    SEARCH_LENGTH.as_millis()
                ),
                Some(SearchEvent::Retry) => {
                    info!("Radio SYNC_SEARCH retry started for up to {} ms", SEARCH_LENGTH.as_millis());
                }
                Some(SearchEvent::TimedOut { retry_in }) => {
                    warn!("Radio SYNC_SEARCH timed out. Next search in {} ms", retry_in.as_millis());
                }
                None => {}
            }

            let next_start = slot_start(epoch, next_slot);
            if search_event.is_some() || now >= next_start {
                let _ = self.eink_event_sender.try_send(EinkEvent::RadioState(search.state()));
            }
            let guard_start = next_start.saturating_sub(SYNC_GUARD);
            let searching = search.active(now);
            let listen_until = slot_end.max(traffic_until);
            if !searching && now >= listen_until && now < guard_start {
                if let Some(active) = clock.take() {
                    self.disable();
                    drop(active);
                    if let Some(slot) = confirmed_slot.take() {
                        slot.log(Instant::now());
                    }
                    self.message.clear();
                    self.next_chunk = None;
                }
                Timer::at(guard_start.min(search.next_change(now))).await;
                continue;
            }

            if clock.is_none() {
                clock = with_deadline(now + SLOT_LENGTH, Hfxo::start()).await.ok();
                active_since = Instant::now();
                if clock.is_none() {
                    warn!("Radio crystal startup timed out");
                }
                continue;
            }

            let slot = (now - epoch).as_ticks() / SLOT_PERIOD.as_ticks();
            let wire_slot = slot as u32;
            let start = slot_start(epoch, slot);
            if now >= next_start {
                if let Some(previous) = confirmed_slot.take() {
                    // Continuous traffic can keep the radio on across multiple slots.
                    previous.log(guard_start);
                }
                next_slot = slot + 1;
                slot_end = start + SLOT_LENGTH;
                search.expect(wire_slot, slot_end);
                if now < slot_end {
                    let delay = (now - start >= SYNC_GUARD).then(|| slot_start(epoch, next_slot) - now);
                    self.send_sync_beacon(wire_slot, delay).await;
                    next_probe = now + SYNC_PROBE_INTERVAL;
                }
                continue;
            }

            if searching && now >= next_probe {
                self.send_sync_beacon(wire_slot, Some(next_start - now)).await;
                next_probe = now + SYNC_PROBE_INTERVAL;
                continue;
            }

            let can_send = now < send_until;
            if can_send && now >= retry_send_at && self.outgoing_pending() {
                let sent = self.send_queued_packet().await;
                let finished = Instant::now();
                if sent {
                    send_until = finished + TRAFFIC_LISTEN;
                    traffic_until = traffic_until.max(send_until);
                } else {
                    retry_send_at = finished + SEND_RETRY_DELAY;
                }
                continue;
            }

            let mut deadline = next_start.min(search.next_change(now));
            if now < slot_end {
                deadline = deadline.min(slot_end);
            }
            if now < traffic_until {
                deadline = deadline.min(traffic_until);
            }
            if searching {
                deadline = deadline.min(next_probe);
            }
            if can_send {
                deadline = deadline.min(send_until);
                if now < retry_send_at {
                    deadline = deadline.min(retry_send_at);
                }
            }
            let outgoing = async {
                if can_send && now >= retry_send_at {
                    TX_PACKETS.ready_to_receive().await;
                } else {
                    core::future::pending::<()>().await;
                }
            };
            match select3(self.radio.receive(&mut self.packet), outgoing, Timer::at(deadline)).await {
                Either3::First(Ok(())) => match self.receive_frame() {
                    Some(Received::Sync { reply: SyncReply::Ack(confirmed), pending }) if confirmed == wire_slot => {
                        let confirmed_at = Instant::now();
                        if self.advertised_pending == Some(confirmed) {
                            if confirmed_at >= send_until
                                && let Some(message) = &mut self.pending_message
                            {
                                // The bridge may have cleared its reassembly buffer while asleep.
                                message.next_chunk = 0;
                            }
                            self.advertised_pending = None;
                            send_until = confirmed_at + TRAFFIC_LISTEN;
                            traffic_until = traffic_until.max(send_until);
                            if pending {
                                // Let the bridge start its queued transmission first.
                                retry_send_at = confirmed_at + SEND_RETRY_DELAY;
                            }
                        }
                        if pending {
                            traffic_until = traffic_until.max(confirmed_at + TRAFFIC_LISTEN);
                        }
                        if search.confirm(confirmed) {
                            let _ = self.eink_event_sender.try_send(EinkEvent::RadioState(RadioState::Synced));
                            slot_end = confirmed_at;
                            confirmed_slot = Some(ConfirmedSlot {
                                number: confirmed,
                                active_since: active_since.max(start.saturating_sub(SYNC_GUARD)),
                            });
                            if searching {
                                info!("Leaving SYNC_SEARCH after bridge ACK for slot {}", confirmed);
                            }
                        }
                    }
                    Some(Received::Sync { reply: SyncReply::Ack(confirmed), .. }) => {
                        debug!("Received bridge sync ACK for slot {} while in slot {}", confirmed, wire_slot);
                    }
                    Some(Received::Sync { reply: SyncReply::Probe, .. }) => {
                        let received_at = Instant::now();
                        if received_at >= next_probe && received_at < next_start {
                            self.send_sync_beacon(wire_slot, Some(next_start - received_at)).await;
                            next_probe = received_at + SYNC_PROBE_INTERVAL;
                        }
                    }
                    Some(Received::BridgeData) => {
                        traffic_until = traffic_until.max(Instant::now() + TRAFFIC_LISTEN);
                    }
                    None => {}
                },
                Either3::First(Err(error)) => warn!("Radio receive failed ({:?})", error),
                _ => {}
            }
        }
    }

    fn outgoing_pending(&self) -> bool {
        self.pending_message.is_some() || !TX_PACKETS.is_empty()
    }

    async fn send_queued_packet(&mut self) -> bool {
        if self.pending_message.is_none() {
            self.pending_message = PendingMessage::dequeue();
        }
        let Some(message) = &mut self.pending_message else {
            return false;
        };
        let mut chunks = message.bytes.chunks(TX_CHUNK_SIZE);
        let count = chunks.len();
        let index = message.next_chunk;
        let frame = Frame {
            header: Header {
                frame_type: FrameType::Data,
                frame_pending: false,
                ack_request: false,
                pan_id_compress: false,
                seq_no_suppress: false,
                ie_present: false,
                version: FrameVersion::Ieee802154_2003,
                seq: self.tx_sequence,
                destination: Some(Address::Short(PanId(count as u16), ShortAddress(index as u16))),
                source: Some(MANAGER_ADDRESS),
                auxiliary_security_header: None,
            },
            content: FrameContent::Data,
            payload: chunks.nth(index).expect("pending message has another chunk"),
            footer: [0; 2],
        };

        let mut bytes = [0; Packet::CAPACITY as usize];
        // The bridge treats the entire MAC payload as ciphertext. The radio supplies the FCS.
        let length = match frame.try_write(&mut bytes, &mut FrameSerDesContext::no_security(FooterMode::None)) {
            Ok(length) => length,
            Err(error) => {
                warn!("Radio data frame encode failed: {:?}", Debug2Format(&error));
                self.pending_message = None;
                return false;
            }
        };
        self.packet.copy_from_slice(&bytes[..length]);
        match self.radio.try_send(&mut self.packet).await {
            Ok(()) => {
                self.tx_sequence = self.tx_sequence.wrapping_add(1);
                message.next_chunk += 1;
                if message.next_chunk == count {
                    self.pending_message = None;
                }
                true
            }
            Err(RadioError::ChannelInUse) => false,
            Err(error) => {
                warn!("Radio data send failed: {:?}", error);
                false
            }
        }
    }

    async fn send_sync_beacon(&mut self, slot: u32, until_next_slot: Option<Duration>) {
        let beacon = SyncBeacon {
            slot,
            period_ms: SLOT_PERIOD.as_millis() as u32,
            length_ms: SLOT_LENGTH.as_millis() as u16,
            until_next_slot_ms: until_next_slot.map(|delay| delay.as_millis() as u32),
        };
        let mut payload_buffer = [0; SyncBeacon::MAX_LEN];
        let payload = match beacon.encode(&mut payload_buffer) {
            Ok(payload) => payload,
            Err(error) => {
                warn!("Radio sync payload encode failed: {:?}", Debug2Format(&error));
                return;
            }
        };

        let pending = self.outgoing_pending();
        let frame = Frame {
            header: Header {
                frame_type: FrameType::Beacon,
                frame_pending: pending,
                ack_request: false,
                pan_id_compress: false,
                seq_no_suppress: false,
                ie_present: false,
                version: FrameVersion::Ieee802154_2003,
                seq: slot as u8,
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
            payload,
            footer: [0; 2],
        };

        let mut bytes = [0; Packet::CAPACITY as usize];
        let length = match frame.try_write(&mut bytes, &mut FrameSerDesContext::no_security(FooterMode::None)) {
            Ok(length) => length,
            Err(error) => {
                warn!("Radio beacon encode failed: {:?}", Debug2Format(&error));
                return;
            }
        };

        self.packet.copy_from_slice(&bytes[..length]);
        match self.radio.try_send(&mut self.packet).await {
            Ok(()) if pending => self.advertised_pending = Some(slot),
            Ok(()) => {}
            Err(error) => warn!("Radio beacon send failed: {:?}", error),
        }
    }

    fn receive_frame(&mut self) -> Option<Received> {
        let frame = match Frame::try_read(&self.packet, FooterMode::None) {
            Ok((frame, _)) => frame,
            Err(error) => {
                warn!("Radio frame parse failed for {} bytes ({:?})", self.packet.len(), Debug2Format(&error));
                return None;
            }
        };
        if frame.header.frame_type == FrameType::Beacon {
            if frame.header.source != Some(MODEM_BRIDGE_ADDRESS) {
                return None;
            }
            let reply = SyncReply::decode(frame.payload)?;
            return Some(Received::Sync { reply, pending: frame.header.frame_pending });
        }
        warn!("radio got frame: {}", frame);
        let seq = frame.header.seq;
        if frame.header.frame_type == FrameType::Data && frame.header.source == Some(REPEATER_ADDRESS) {
            match frame.payload.try_into() {
                Ok(bytes) => info!("Repeater battery voltage: {} mV", u16::from_le_bytes(bytes)),
                Err(_) => warn!("Repeater battery packet expected 2 bytes (got {})", frame.payload.len()),
            }
            return None;
        }
        if frame.header.frame_type != FrameType::Data || frame.header.source != Some(MODEM_BRIDGE_ADDRESS) {
            warn!(
                "Radio frame {} rejected (type {:?}, source {:?}, expected Data from {:?})",
                seq, frame.header.frame_type, frame.header.source, MODEM_BRIDGE_ADDRESS
            );
            return None;
        }
        // The bridge uses the destination PAN ID and short address for the chunk count and index.
        let Some(Address::Short(PanId(count), ShortAddress(index))) = frame.header.destination else {
            warn!("Radio frame {} requires a short destination (got {:?})", seq, frame.header.destination);
            return None;
        };
        // The nRF hardware strips the FCS. The bridge's two zero footer bytes are part of its payload.
        let Some((payload, _)) = frame.payload.split_last_chunk::<2>() else {
            warn!("Radio frame {} has no complete bridge footer ({} payload bytes)", seq, frame.payload.len());
            return None;
        };

        if index == 0 {
            self.message.clear();
        } else if self.next_chunk != Some((count, index, seq)) {
            warn!(
                "Radio chunk rejected (count {}, index {}, seq {}, expected {:?} as count, index, seq)",
                count, index, seq, self.next_chunk
            );
            return None;
        }
        if index >= count || self.message.extend_from_slice(payload).is_err() {
            warn!(
                "Radio chunk index or buffer limit exceeded (seq {}, index {}, count {}, buffered {} bytes, chunk {} bytes, capacity {})",
                seq,
                index,
                count,
                self.message.len(),
                payload.len(),
                self.message.capacity()
            );
            self.next_chunk = None;
            return None;
        }
        if index + 1 < count {
            let expected_seq = seq.wrapping_add(1);
            self.next_chunk = Some((count, index + 1, expected_seq));
            warn!("Radio awaiting next chunk (count {}, index {}, seq {})", count, index + 1, expected_seq);
            return Some(Received::BridgeData);
        }
        self.next_chunk = None;

        match RxMessage::from_bytes_encrypted(&self.message) {
            Ok(message) => {
                info!("Radio received {:?}", Debug2Format(&message));
                if RX_PACKETS.try_send(message).is_err() {
                    warn!("Radio receive queue full, dropping message");
                }
            }
            Err(error) => warn!("Radio message decode failed: {:?}", Debug2Format(&error)),
        }
        Some(Received::BridgeData)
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
                PeripheralRadioState::Disabled => return,
                PeripheralRadioState::RxDisable | PeripheralRadioState::TxDisable => {}
                PeripheralRadioState::Rx | PeripheralRadioState::Tx => {
                    registers.tasks_stop().write_value(1);
                    while registers.state().read().state() == state {}
                }
                _ => {
                    registers.tasks_disable().write_value(1);
                    while registers.state().read().state() != PeripheralRadioState::Disabled {}
                    return;
                }
            }
        }
    }
}
