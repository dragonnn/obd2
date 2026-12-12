mod bridge_sync;

use ::radio::{
    Incoming, RadioDriver, SLOT_LENGTH, SLOT_PERIOD, SYNC_GUARD, SYNC_PROBE_INTERVAL, SearchEvent, SendProgress,
    SyncBeacon, SyncReply, TRAFFIC_LISTEN,
};
pub use bridge_sync::RadioState;
use bridge_sync::{BridgeSync, SEARCH_LENGTH};
use defmt::{Debug2Format, debug, info, warn};
use embassy_futures::select::{Either3, select3};
use embassy_nrf::{Peri, peripherals};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    channel::{Channel, Sender},
};
use embassy_time::{Duration, Instant, Timer, with_deadline};
use types::{RxMessage, TxFrame, TxMessage};

use crate::prelude::{EinkEvent, EinkSender, eink_event_sender};

const SEND_RETRY_DELAY: Duration = Duration::from_millis(2);
// The bridge reassembles messages in a 512-byte buffer before forwarding them to the modem.
const TX_MESSAGE_CAPACITY: usize = 512;

const QN: usize = 8;
pub type RadioSender = Sender<'static, CriticalSectionRawMutex, TxFrame, QN>;

pub fn sender() -> RadioSender {
    TX_PACKETS.sender()
}

/// Application messages for the bridge, sent after it acknowledges the pending beacon.
static TX_PACKETS: Channel<CriticalSectionRawMutex, TxFrame, QN> = Channel::new();
/// Application messages decoded from the bridge.
pub(crate) static RX_PACKETS: Channel<CriticalSectionRawMutex, RxMessage, 8> = Channel::new();

struct PendingMessage {
    bytes: heapless::Vec<u8, TX_MESSAGE_CAPACITY>,
    progress: SendProgress,
}

impl PendingMessage {
    fn dequeue() -> Option<Self> {
        let message = TxMessage::new(TX_PACKETS.try_receive().ok()?);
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
        Some(Self { bytes: buffer, progress: SendProgress::default() })
    }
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
pub async fn run(peripheral: Peri<'static, peripherals::RADIO>) {
    ScheduledRadio {
        radio: RadioDriver::manager(peripheral),
        eink_event_sender: eink_event_sender(),
        pending_message: None,
        advertised_pending: None,
    }
    .run()
    .await;
}

struct ScheduledRadio {
    radio: RadioDriver<1024>,
    eink_event_sender: EinkSender,
    pending_message: Option<PendingMessage>,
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
                if self.radio.awake() {
                    self.radio.sleep();
                    if let Some(slot) = confirmed_slot.take() {
                        slot.log(Instant::now());
                    }
                }
                Timer::at(guard_start.min(search.next_change(now))).await;
                continue;
            }

            if !self.radio.awake() {
                let _ = with_deadline(now + SLOT_LENGTH, self.radio.wake()).await;
                active_since = Instant::now();
                if !self.radio.awake() {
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
            match select3(self.radio.receive(), outgoing, Timer::at(deadline)).await {
                Either3::First(Ok(())) => match self.radio.decode() {
                    Some(Incoming::Reply { reply: SyncReply::Ack(confirmed), pending }) if confirmed == wire_slot => {
                        let confirmed_at = Instant::now();
                        if self.advertised_pending == Some(confirmed) {
                            if confirmed_at >= send_until
                                && let Some(message) = &mut self.pending_message
                            {
                                // The bridge may have cleared its reassembly buffer while asleep.
                                message.progress = SendProgress::default();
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
                    Some(Incoming::Reply { reply: SyncReply::Ack(confirmed), .. }) => {
                        debug!("Received bridge sync ACK for slot {} while in slot {}", confirmed, wire_slot);
                    }
                    Some(Incoming::Reply { reply: SyncReply::Probe, .. }) => {
                        let received_at = Instant::now();
                        if received_at >= next_probe && received_at < next_start {
                            self.send_sync_beacon(wire_slot, Some(next_start - received_at)).await;
                            next_probe = received_at + SYNC_PROBE_INTERVAL;
                        }
                    }
                    Some(Incoming::Fragment) => {
                        traffic_until = traffic_until.max(Instant::now() + TRAFFIC_LISTEN);
                    }
                    Some(Incoming::Message(bytes)) => {
                        match RxMessage::from_bytes_encrypted(bytes) {
                            Ok(message) => {
                                info!("Radio received {:?}", Debug2Format(&message));
                                if RX_PACKETS.try_send(message).is_err() {
                                    warn!("Radio receive queue full, dropping message");
                                }
                            }
                            Err(error) => warn!("Radio message decode failed: {:?}", Debug2Format(&error)),
                        }

                        traffic_until = traffic_until.max(Instant::now() + TRAFFIC_LISTEN);
                    }
                    Some(Incoming::Battery(mv)) => info!("Repeater battery voltage: {} mV", mv),
                    _ => {}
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
        let Some(done) = self.radio.send_fragment(&message.bytes, &mut message.progress).await else {
            return false;
        };
        if done {
            self.pending_message = None;
        }
        true
    }

    async fn send_sync_beacon(&mut self, slot: u32, until_next_slot: Option<Duration>) {
        let beacon = SyncBeacon {
            slot,
            period_ms: SLOT_PERIOD.as_millis() as u32,
            length_ms: SLOT_LENGTH.as_millis() as u16,
            until_next_slot_ms: until_next_slot.map(|delay| delay.as_millis() as u32),
        };
        let pending = self.outgoing_pending();
        if self.radio.send_beacon(beacon, pending).await && pending {
            self.advertised_pending = Some(slot);
        }
    }
}
