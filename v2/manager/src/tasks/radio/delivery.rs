use embassy_futures::join::join_array;
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    channel::{Channel, Sender},
    signal::Signal,
};
use embassy_time::{Duration, Instant, with_deadline};
use types::{MessageId, TxFrame, TxMessage};

use super::{TRAFFIC_LISTEN, acks};

pub(super) const MAX_PENDING: usize = 8;
const MAX_ATTEMPTS: u8 = 5;
const LOCAL_TIMEOUT: Duration = Duration::from_millis(500);
const REMOTE_TIMEOUT: Duration = Duration::from_secs(35);
// The bridge reassembles messages in a 512-byte buffer before forwarding to the modem.
type Payload = heapless::Vec<u8, 512>;

pub type RadioSender = Sender<'static, CriticalSectionRawMutex, TxFrame, MAX_PENDING>;
static FRAMES: Channel<CriticalSectionRawMutex, TxFrame, MAX_PENDING> = Channel::new();

pub fn sender() -> RadioSender {
    FRAMES.sender()
}

// Each worker has at most one attempt in the radio queue or on air.
type Completion = Signal<CriticalSectionRawMutex, Option<Instant>>;
static COMPLETIONS: [Completion; MAX_PENDING] = [const { Signal::new() }; MAX_PENDING];
pub(super) static TX_PACKETS: Channel<CriticalSectionRawMutex, Attempt, MAX_PENDING> = Channel::new();

pub(super) struct Attempt {
    id: MessageId,
    retry: bool,
    timeout: Duration,
    pub(super) bytes: Payload,
    completion: &'static Completion,
}

impl Attempt {
    pub(super) fn cancel_if_acked(&self) -> bool {
        if self.retry && acks::contains(self.id) {
            self.completion.signal(None);
            return true;
        }
        false
    }

    pub(super) fn sent(&self, traffic_until: &mut Instant) {
        // Start both timers at the final fragment. Overlapping attempts can only
        // extend the receive window, even if a shorter local ACK is due first.
        let ack_deadline = Instant::now() + self.timeout;
        *traffic_until = (*traffic_until).max(ack_deadline + TRAFFIC_LISTEN);
        if !self.retry {
            // IDs restart at boot. Only the radio task records ACKs, so none for this
            // transmission can have arrived before we return to its receive loop.
            acks::forget(self.id);
        }
        self.completion.signal(Some(ack_deadline));
    }
}

pub(super) async fn run() {
    // All workers share the task waker and drain the same FIFO of application frames.
    join_array(core::array::from_fn::<_, MAX_PENDING, _>(|i| worker(&COMPLETIONS[i]))).await;
}

async fn worker(completion: &'static Completion) {
    loop {
        let message = TxMessage::new(FRAMES.receive().await);
        let id = message.id;
        let timeout = if message.needs_ack() { REMOTE_TIMEOUT } else { LOCAL_TIMEOUT };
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

        for attempt in 1..=MAX_ATTEMPTS {
            // Each worker owns one queue slot until the radio signals completion.
            let packet = Attempt { id, retry: attempt > 1, timeout, bytes: payload.clone(), completion };
            assert!(TX_PACKETS.try_send(packet).is_ok());
            let Some(ack_deadline) = completion.wait().await else {
                // A late ACK cancelled the retry while waiting for a radio slot.
                break;
            };
            if with_deadline(ack_deadline, acks::wait(id)).await.is_ok() {
                if attempt > 1 {
                    info!("Radio ACK {:?} after {} attempts", id, attempt);
                }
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
