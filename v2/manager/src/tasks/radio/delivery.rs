use embassy_futures::{
    join::join_array,
    select::{Either, select},
};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    channel::{Channel, Sender},
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer, with_deadline};
use types::{MessageId, Obd2Frame, TxFrame, TxMessage};

use super::{TRAFFIC_LISTEN, acks};

pub(super) const MAX_PENDING: usize = 8;
const MAX_ATTEMPTS: u8 = 5;
const DATA_GAP: Duration = Duration::from_millis(40);
const LOCAL_TIMEOUT: Duration = Duration::from_millis(500);
const REMOTE_TIMEOUT: Duration = Duration::from_secs(35);
// The bridge reassembles messages in a 512-byte buffer before forwarding to the modem.
type Payload = heapless::Vec<u8, 512>;

pub type RadioSender = Sender<'static, CriticalSectionRawMutex, TxFrame, MAX_PENDING>;
static FRAMES: Channel<CriticalSectionRawMutex, TxFrame, MAX_PENDING> = Channel::new();
// A telemetry flush can fill FRAMES. Keep CAN and UART responsive even then.
static OBD2_RESPONSES: Channel<CriticalSectionRawMutex, Obd2Frame, MAX_PENDING> = Channel::new();

pub struct Obd2ResponseSender(Sender<'static, CriticalSectionRawMutex, Obd2Frame, MAX_PENDING>);

pub fn obd2_response_sender() -> Obd2ResponseSender {
    Obd2ResponseSender(OBD2_RESPONSES.sender())
}

impl Obd2ResponseSender {
    pub fn send(&self, response: Obd2Frame) {
        if self.0.try_send(response).is_err() {
            warn!("Radio OBD2 response queue full");
        }
    }
}

pub fn sender() -> RadioSender {
    FRAMES.sender()
}

enum Outcome {
    Sent { at: Instant, deadline: Instant },
    LateAck(Instant),
}

// Each worker has at most one attempt in the radio queue or on air.
type Completion = Signal<CriticalSectionRawMutex, Outcome>;
static COMPLETIONS: [Completion; MAX_PENDING] = [const { Signal::new() }; MAX_PENDING];
pub(super) static TX_PACKETS: Channel<CriticalSectionRawMutex, Attempt, MAX_PENDING> = Channel::new();

/// Race this with RX so a queued message cannot interrupt reception during the gap.
pub(super) async fn wait_for_data(next_data_at: Instant, in_progress: bool) {
    if !in_progress {
        TX_PACKETS.ready_to_receive().await;
    }
    if Instant::now() < next_data_at {
        Timer::at(next_data_at).await;
    }
}

pub(super) struct Attempt {
    id: MessageId,
    kind: &'static str,
    number: u8,
    remote: bool,
    pub(super) bytes: Payload,
    completion: &'static Completion,
}

impl Attempt {
    pub(super) fn cancel_if_acked(&self) -> bool {
        if self.number > 1
            && let Some(at) = acks::received_at(self.id)
        {
            self.completion.signal(Outcome::LateAck(at));
            return true;
        }
        false
    }

    /// Called after the final fragment. Return the earliest start of the next data message.
    pub(super) fn sent(&self, traffic_until: &mut Instant) -> Instant {
        let sent_at = Instant::now();
        let deadline = sent_at + if self.remote { REMOTE_TIMEOUT } else { LOCAL_TIMEOUT };
        *traffic_until = (*traffic_until).max(deadline + TRAFFIC_LISTEN);
        if self.number == 1 {
            // IDs restart at boot. Only the radio task records ACKs, so none for this
            // transmission can have arrived before we return to its receive loop.
            acks::forget(self.id);
        }
        info!("Radio TX done {:?} kind={} remote={} attempt={}", self.id, self.kind, self.remote, self.number);
        self.completion.signal(Outcome::Sent { at: sent_at, deadline });
        sent_at + DATA_GAP
    }
}

pub(super) async fn run() {
    // All workers share the task waker and drain the same queues.
    join_array(core::array::from_fn::<_, MAX_PENDING, _>(|i| worker(&COMPLETIONS[i]))).await;
}

async fn worker(completion: &'static Completion) {
    loop {
        let frame = match select(OBD2_RESPONSES.receive(), FRAMES.receive()).await {
            Either::First(response) => TxFrame::Obd2Frame(response),
            Either::Second(frame) => frame,
        };
        let message = TxMessage::new(frame);
        let id = message.id;
        let kind: &'static str = match &message.frame {
            TxFrame::State(state) => state.into(),
            TxFrame::Obd2Pid(pid) => pid.into(),
            frame => frame.into(),
        };
        let remote = message.needs_ack();
        let bytes = match message.to_vec_encrypted() {
            Ok(bytes) => bytes,
            Err(error) => {
                warn!("Radio message encode failed: {:?}", defmt::Debug2Format(&error));
                continue;
            }
        };
        let Ok(payload) = Payload::from_slice(&bytes) else {
            warn!("Radio message exceeds bridge capacity ({} bytes)", bytes.len());
            continue;
        };
        drop(bytes);
        drop(message);

        let mut first_sent_at = None;
        let mut last_sent_at = Instant::MIN;
        for attempt in 1..=MAX_ATTEMPTS {
            // Each worker owns one queue slot until the radio signals completion.
            let packet = Attempt { id, kind, number: attempt, remote, bytes: payload.clone(), completion };
            assert!(TX_PACKETS.try_send(packet).is_ok());
            let receipt = match completion.wait().await {
                Outcome::Sent { at, deadline } => {
                    first_sent_at.get_or_insert(at);
                    last_sent_at = at;
                    with_deadline(deadline, acks::wait(id)).await.ok().map(|ack| (ack, attempt))
                }
                // This retry was still queued when the previous transmission was acknowledged.
                Outcome::LateAck(ack) => Some((ack, attempt - 1)),
            };
            if let Some((ack, attempts)) = receipt {
                info!(
                    "Radio ACK {:?} kind={} attempts={} last={} ms total={} ms",
                    id,
                    kind,
                    attempts,
                    (ack - last_sent_at).as_millis(),
                    (ack - first_sent_at.unwrap()).as_millis()
                );
                break;
            }
            if attempt == MAX_ATTEMPTS {
                warn!("Radio ACK {:?} timed out after {} attempts", id, attempt);
            } else {
                warn!("Radio ACK {:?} timed out, scheduling attempt {}", id, attempt + 1);
            }
        }
    }
}
