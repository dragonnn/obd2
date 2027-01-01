mod acks;
pub mod activity;
mod bridge_sync;
mod delivery;

use ::radio::{
    Incoming, RadioDriver, SLOT_LENGTH, SLOT_PERIOD, SYNC_GUARD, SYNC_PROBE_INTERVAL, SearchEvent, SendProgress,
    SyncBeacon, SyncReply, TRAFFIC_LISTEN,
};
pub use bridge_sync::RadioState;
use bridge_sync::{BridgeSync, SEARCH_LENGTH};
use defmt::{Debug2Format, debug, info, warn};
use delivery::{Attempt, TX_PACKETS};
pub use delivery::{Obd2ResponseSender, RadioSender, obd2_response_sender, sender};
use embassy_futures::select::{Either4, select4};
use embassy_nrf::{Peri, peripherals};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    pubsub::{DynSubscriber, PubSubChannel},
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer, with_deadline};
use types::{RxFrame, RxMessage};

use crate::prelude::{EinkEvent, EinkSender, eink_event_sender};

const SEND_RETRY_DELAY: Duration = Duration::from_millis(2);

static KEEP_ON: Signal<CriticalSectionRawMutex, bool> = Signal::new();

/// Keep the manager listening between slots. Disabling restores scheduled sleep
/// without cutting short sync searches or outstanding ACK windows.
pub fn keep_on(enabled: bool) {
    KEEP_ON.signal(enabled);
}

#[embassy_executor::task]
pub async fn run_delivery() {
    delivery::run().await;
}

/// Broadcast non-ACK frames to active subscribers. Slow readers can lag by eight frames.
static RX_PACKETS: PubSubChannel<CriticalSectionRawMutex, RxFrame, 8, 8, 1> = PubSubChannel::new();

pub type RadioReceiver = DynSubscriber<'static, RxFrame>;

/// Subscribe once per task and keep the receiver across loop iterations.
pub fn receiver() -> RadioReceiver {
    RX_PACKETS.dyn_subscriber().expect("radio subscriber limit reached")
}

struct PendingMessage {
    attempt: Attempt,
    progress: SendProgress,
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
        let mut always_listen = false;
        let mut next_slot = 0;
        let mut slot_end = epoch;
        let mut traffic_until = epoch;
        let mut send_until = epoch;
        let mut next_probe = epoch;
        let mut next_data_at = epoch;
        let mut active_since = epoch;
        let mut confirmed_slot: Option<ConfirmedSlot> = None;

        loop {
            let now = Instant::now();
            let search_event = search.update(now);
            match search_event {
                Some(SearchEvent::MissedAck { slot, last_confirmed }) => warn!(
                    "Radio sync lost after {} missed bridge ACKs through slot {} (last confirmed slot {}). Entering SYNC_SEARCH for up to {} ms",
                    slot.wrapping_sub(last_confirmed),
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
            if !always_listen && !searching && now >= listen_until && now < guard_start {
                if self.radio.awake() {
                    self.radio.sleep();
                    if let Some(slot) = confirmed_slot.take() {
                        slot.log(Instant::now());
                    }
                }
                let wake_at = guard_start.min(search.next_change(now));
                if let Ok(enabled) = with_deadline(wake_at, KEEP_ON.wait()).await {
                    always_listen = enabled;
                }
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
            if can_send && now >= next_data_at && self.outgoing_pending() {
                let sent = self.send_queued_packet(&mut traffic_until, &mut next_data_at).await;
                let finished = Instant::now();
                if sent {
                    send_until = finished + TRAFFIC_LISTEN;
                    traffic_until = traffic_until.max(send_until);
                } else {
                    next_data_at = finished + SEND_RETRY_DELAY;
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
            }
            let outgoing = async {
                if !can_send {
                    core::future::pending::<()>().await;
                }
                delivery::wait_for_data(next_data_at, self.pending_message.is_some()).await;
            };
            match select4(self.radio.receive(), KEEP_ON.wait(), outgoing, Timer::at(deadline)).await {
                Either4::First(Ok(())) => match self.radio.decode() {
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
                                next_data_at = next_data_at.max(confirmed_at + SEND_RETRY_DELAY);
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
                                activity::RX.notify();
                                match message.frame {
                                    RxFrame::TxFrameAck(id) => acks::record(id),
                                    frame => RX_PACKETS.immediate_publisher().publish_immediate(frame),
                                }
                            }
                            Err(error) => warn!("Radio message decode failed: {:?}", Debug2Format(&error)),
                        }

                        traffic_until = traffic_until.max(Instant::now() + TRAFFIC_LISTEN);
                    }
                    Some(Incoming::Battery(mv)) => info!("Repeater battery voltage: {} mV", mv),
                    _ => {}
                },
                Either4::Second(enabled) => always_listen = enabled,
                Either4::First(Err(error)) => warn!("Radio receive failed ({:?})", error),
                _ => {}
            }
        }
    }

    fn outgoing_pending(&self) -> bool {
        self.pending_message.is_some() || !TX_PACKETS.is_empty()
    }

    async fn send_queued_packet(&mut self, traffic_until: &mut Instant, next_data_at: &mut Instant) -> bool {
        if self.pending_message.is_none() {
            self.pending_message = TX_PACKETS
                .try_receive()
                .ok()
                .map(|attempt| PendingMessage { attempt, progress: SendProgress::default() });
        }
        let Some(message) = &mut self.pending_message else {
            return false;
        };
        if message.attempt.cancel_if_acked() {
            self.pending_message = None;
            return false;
        }
        let Some(done) = self.radio.send_fragment(&message.attempt.bytes, &mut message.progress).await else {
            return false;
        };
        if done {
            activity::TX.notify();
            *next_data_at = message.attempt.sent(traffic_until);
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
