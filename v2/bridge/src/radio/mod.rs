mod schedule;

use byte::{TryRead as _, TryWrite as _};
use defmt::{Debug2Format, info, warn};
use embassy_futures::select::{Either3, select, select3};
use embassy_nrf::{
    Peri, bind_interrupts, pac, peripherals,
    radio::{
        self, Error,
        ieee802154::{Cca, Packet, Radio, RadioState},
    },
};
use embassy_time::{Duration, Instant, Timer};
use ieee802154::mac::{
    Address, FooterMode, Frame, FrameContent, FrameSerDesContext, FrameType, FrameVersion, Header,
    PanId, ShortAddress,
    beacon::{
        Beacon, BeaconOrder, GuaranteedTimeSlotInformation, PendingAddress, SuperframeOrder,
        SuperframeSpecification,
    },
};
use types::{
    State, TxFrame, TxMessage,
    radio::{self as radio_config, SyncReply},
};

use crate::{
    hfxo::Hfxo,
    modem_uart::{UARTE_RECEIVE_CHANNEL, UARTE_SEND_CHANNEL},
};
use schedule::{Listen, Schedule};

bind_interrupts!(struct Irqs {
    RADIO => radio::InterruptHandler<peripherals::RADIO>;
});

// The manager and the legacy dashboard share the same source address.
const DASHBOARD_ADDRESS: Address = Address::Short(
    PanId(radio_config::MANAGER_ADDRESS),
    ShortAddress(radio_config::MANAGER_ADDRESS),
);
const BRIDGE_ADDRESS: Address = Address::Short(
    PanId(radio_config::MODEM_BRIDGE_ADDRESS),
    ShortAddress(radio_config::MODEM_BRIDGE_ADDRESS),
);
const CHUNK_SIZE: usize = 100;
// Separate the probes over successive attempts if both radios start transmitting together.
const PROBE_PERIOD: Duration =
    Duration::from_millis(radio_config::SYNC_PROBE_INTERVAL_MS + radio_config::SYNC_GUARD_MS / 4);

#[embassy_executor::task]
pub(super) async fn run(peripheral: Peri<'static, peripherals::RADIO>) {
    let mut radio = Radio::new(peripheral, Irqs);
    radio.set_channel(15);
    radio.set_cca(Cca::CarrierSense);

    ScheduledRadio {
        radio,
        packet: Packet::new(),
        schedule: Schedule::new(Instant::now()),
        logged_search_end: None,
        dashboard: DashboardMessage::default(),
        // The legacy receiver starts with zero as its last received sequence number.
        tx_sequence: 1,
    }
    .run()
    .await;
}

struct ScheduledRadio {
    radio: Radio<'static>,
    packet: Packet,
    schedule: Schedule,
    logged_search_end: Option<Instant>,
    dashboard: DashboardMessage,
    tx_sequence: u8,
}

#[derive(Clone, Copy)]
struct SynchronizedSlot {
    number: u32,
    active_since: Instant,
    next_guard: Instant,
}

impl SynchronizedSlot {
    fn log(self, now: Instant) {
        let end = now.min(self.next_guard);
        info!(
            "Radio synchronized to manager slot {} (active {} ms)",
            self.number,
            end.saturating_duration_since(self.active_since).as_millis()
        );
    }
}

impl ScheduledRadio {
    async fn run(mut self) -> ! {
        let mut next_probe = Instant::now();
        loop {
            if let Listen::SleepUntil(start) = self.schedule.listen(Instant::now()) {
                select(Timer::at(start), UARTE_RECEIVE_CHANNEL.ready_to_receive()).await;
            }

            let clock = Hfxo::start().await;
            let active_since = Instant::now();
            let mut synchronized_slot: Option<SynchronizedSlot> = None;
            loop {
                let now = Instant::now();
                if let Some(slot) = synchronized_slot.filter(|slot| now >= slot.next_guard) {
                    synchronized_slot = None;
                    slot.log(now);
                }
                self.log_search(now);
                let end = match self.schedule.listen(now) {
                    Listen::Until(end) => end,
                    Listen::SleepUntil(_) => {
                        if let Ok(bytes) = UARTE_RECEIVE_CHANNEL.try_receive() {
                            self.transmit_modem(&bytes).await;
                            continue;
                        }
                        break;
                    }
                };
                let probe = self.schedule.next_probe(now, next_probe);
                if now >= probe {
                    next_probe = now + PROBE_PERIOD;
                    self.send_sync(SyncReply::Probe, false).await;
                    continue;
                }
                match select3(
                    self.radio.receive(&mut self.packet),
                    UARTE_RECEIVE_CHANNEL.receive(),
                    Timer::at(end.min(probe)),
                )
                .await
                {
                    Either3::First(Ok(())) => {
                        if let Some(number) = self.receive_frame().await {
                            let (guard_start, next_guard) =
                                self.schedule.synchronized_slot_bounds();
                            let slot = SynchronizedSlot {
                                number,
                                active_since: active_since.max(guard_start),
                                next_guard,
                            };
                            if let Some(previous) = synchronized_slot.replace(slot)
                                && previous.number != number
                            {
                                previous.log(Instant::now());
                            }
                        }
                    }
                    Either3::First(Err(error)) => warn!("Radio receive failed: {:?}", error),
                    Either3::Second(bytes) => self.transmit_modem(&bytes).await,
                    Either3::Third(()) => {}
                }
            }
            self.disable();
            drop(clock);
            if let Some(slot) = synchronized_slot {
                slot.log(Instant::now());
            }
            // Fragments must all arrive in one continuously open receive window.
            self.dashboard = DashboardMessage::default();
        }
    }

    fn log_search(&mut self, now: Instant) {
        let (start, end, missed_slot) = self.schedule.search_window(now);
        if self
            .logged_search_end
            .is_some_and(|previous_end| now >= previous_end)
        {
            self.logged_search_end = None;
            warn!(
                "Radio SYNC_SEARCH timed out. Next search in {} ms",
                start.saturating_duration_since(now).as_millis()
            );
        }
        if start <= now && now < end && self.logged_search_end.is_none() {
            self.logged_search_end = Some(end);
            if let Some(slot) = missed_slot {
                warn!(
                    "Radio sync lost after missing manager beacon for slot {}. Entering SYNC_SEARCH for up to {} ms",
                    slot,
                    (end - now).as_millis()
                );
            } else {
                info!(
                    "Radio SYNC_SEARCH started for up to {} ms",
                    (end - now).as_millis()
                );
            }
        }
    }

    async fn receive_frame(&mut self) -> Option<u32> {
        let received_at = Instant::now();
        let frame = match Frame::try_read(&self.packet, FooterMode::None) {
            Ok((frame, _)) => frame,
            Err(error) => {
                warn!("Radio frame parse failed: {:?}", Debug2Format(&error));
                return None;
            }
        };
        if frame.header.source != Some(DASHBOARD_ADDRESS) {
            return None;
        }
        match frame.header.frame_type {
            FrameType::Beacon => {
                let slot = self.schedule.synchronize(received_at, frame.payload)?;
                let manager_pending = frame.header.frame_pending;
                let bridge_pending = !UARTE_RECEIVE_CHANNEL.is_empty();
                if self.logged_search_end.take().is_some() {
                    info!("Leaving SYNC_SEARCH after manager beacon for slot {}", slot);
                }
                if self.send_sync(SyncReply::Ack(slot), bridge_pending).await {
                    self.schedule
                        .sync_ack_sent(Instant::now(), manager_pending || bridge_pending);
                }
                return Some(slot);
            }
            FrameType::Data => {
                let Some(complete) = self.dashboard.push(&frame) else {
                    return None;
                };
                // Keep the receiver awake from the first accepted fragment.
                self.schedule.dashboard_traffic(received_at);
                if complete {
                    match TxMessage::from_bytes_encrypted(&self.dashboard.bytes) {
                        Ok(TxMessage {
                            frame: TxFrame::State(State::Shutdown(duration)),
                            ..
                        }) => {
                            let sleep = u64::try_from(duration.as_millis())
                                .ok()
                                .and_then(Duration::try_from_millis);
                            if let Some(sleep) = sleep {
                                self.schedule.shutdown_announced(received_at, sleep);
                                info!("Scheduled dashboard wake in {} ms", sleep.as_millis());
                            } else {
                                warn!("Dashboard shutdown duration out of range");
                            }
                        }
                        Ok(_) => {}
                        Err(error) => warn!(
                            "Dashboard message decode failed: {:?}",
                            Debug2Format(&error)
                        ),
                    }
                    // Forward the original ciphertext, including messages the bridge cannot decode.
                    UARTE_SEND_CHANNEL.send(self.dashboard.bytes.clone()).await;
                }
            }
            _ => {}
        }
        None
    }

    async fn send_sync(&mut self, reply: SyncReply, pending: bool) -> bool {
        let mut payload = [0; SyncReply::MAX_LEN];
        let frame = Frame {
            header: Header {
                frame_type: FrameType::Beacon,
                frame_pending: pending,
                ack_request: false,
                pan_id_compress: false,
                seq_no_suppress: false,
                ie_present: false,
                version: FrameVersion::Ieee802154_2003,
                seq: self.tx_sequence,
                destination: None,
                source: Some(BRIDGE_ADDRESS),
                auxiliary_security_header: None,
            },
            content: FrameContent::Beacon(Beacon {
                superframe_spec: SuperframeSpecification {
                    beacon_order: BeaconOrder::OnDemand,
                    superframe_order: SuperframeOrder::Inactive,
                    final_cap_slot: 15,
                    battery_life_extension: false,
                    pan_coordinator: false,
                    association_permit: false,
                },
                guaranteed_time_slot_info: GuaranteedTimeSlotInformation::new(),
                pending_address: PendingAddress::new(),
            }),
            payload: reply.encode(&mut payload),
            footer: [0; 2],
        };
        let mut bytes = [0; Packet::CAPACITY as usize];
        let len = match frame.try_write(
            &mut bytes,
            &mut FrameSerDesContext::no_security(FooterMode::None),
        ) {
            Ok(len) => len,
            Err(error) => {
                warn!("Radio sync encode failed: {:?}", Debug2Format(&error));
                return false;
            }
        };
        self.packet.copy_from_slice(&bytes[..len]);
        let retry_until = Instant::now() + Duration::from_millis(radio_config::SYNC_GUARD_MS);
        loop {
            match self.radio.try_send(&mut self.packet).await {
                Ok(()) => {
                    self.tx_sequence = self.tx_sequence.wrapping_add(1);
                    return true;
                }
                // The repeater may still be forwarding the beacon we just acknowledged.
                Err(Error::ChannelInUse)
                    if matches!(reply, SyncReply::Ack(_)) && Instant::now() < retry_until =>
                {
                    Timer::after_millis(2).await;
                }
                Err(Error::ChannelInUse) => {
                    if let SyncReply::Ack(slot) = reply {
                        warn!(
                            "Radio sync ACK for slot {} could not be sent because the channel is busy",
                            slot
                        );
                    }
                    return false;
                }
                Err(error) => {
                    warn!("Radio sync send failed: {:?}", error);
                    return false;
                }
            }
        }
    }

    async fn transmit_modem(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Err(error) = self.send_fragments(bytes).await {
            warn!("Error sending modem packet: {:?}", error);
        }
        self.schedule.modem_sent(Instant::now());
    }

    async fn send_fragments(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let chunks = bytes.chunks(CHUNK_SIZE);
        let count = chunks.len() as u16;
        let mut buffer = [0; Packet::CAPACITY as usize];
        for (index, payload) in chunks.enumerate() {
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
                    destination: Some(Address::Short(PanId(count), ShortAddress(index as u16))),
                    source: Some(BRIDGE_ADDRESS),
                    auxiliary_security_header: None,
                },
                content: FrameContent::Data,
                payload,
                footer: [0; 2],
            };
            // Keep the two payload bytes the legacy dashboard removes after hardware FCS validation.
            let len = match frame.try_write(
                &mut buffer,
                &mut FrameSerDesContext::no_security(FooterMode::Explicit),
            ) {
                Ok(len) => len,
                Err(error) => {
                    warn!("Radio frame encode failed: {:?}", Debug2Format(&error));
                    return Ok(());
                }
            };
            self.packet.copy_from_slice(&buffer[..len]);
            self.radio.try_send(&mut self.packet).await?;
            self.tx_sequence = self.tx_sequence.wrapping_add(1);
        }
        Ok(())
    }

    fn disable(&mut self) {
        // As in the manager, a cancelled receive can leave the radio in RXIDLE.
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

#[derive(Default)]
struct DashboardMessage {
    bytes: heapless::Vec<u8, 512>,
    next_chunk: Option<(u16, u16, u8)>,
    last_sequence: Option<u8>,
}

impl DashboardMessage {
    /// Return whether an accepted fragment completes the message.
    fn push(&mut self, frame: &Frame<'_>) -> Option<bool> {
        let Some(Address::Short(PanId(count), ShortAddress(index))) = frame.header.destination
        else {
            return None;
        };
        let sequence = frame.header.seq;
        if index >= count || self.last_sequence == Some(sequence) {
            return None;
        }
        if index == 0 {
            self.bytes.clear();
        } else if self.next_chunk != Some((count, index, sequence)) {
            return None;
        }
        if self.bytes.extend_from_slice(frame.payload).is_err() {
            self.next_chunk = None;
            warn!("Dashboard message exceeds UART capacity");
            return None;
        }

        self.last_sequence = Some(sequence);
        let complete = index + 1 == count;
        self.next_chunk = if complete {
            None
        } else {
            Some((count, index + 1, sequence.wrapping_add(1)))
        };
        Some(complete)
    }
}
