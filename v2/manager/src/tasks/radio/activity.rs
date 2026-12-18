use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    pubsub::{DynSubscriber, PubSubChannel},
};
use embassy_time::{Duration, Instant, with_deadline};

const HOLD: Duration = Duration::from_millis(200);

pub static TX: Activity = Activity::new();
pub static RX: Activity = Activity::new();

pub struct Activity(PubSubChannel<CriticalSectionRawMutex, (), 8, 1, 1>);

impl Activity {
    const fn new() -> Self {
        Self(PubSubChannel::new())
    }

    pub(super) fn notify(&self) {
        self.0.immediate_publisher().publish_immediate(());
    }

    pub fn subscribe(&'static self) -> Indicator {
        Indicator { events: self.0.dyn_subscriber().unwrap(), until: None }
    }
}

pub struct Indicator {
    events: DynSubscriber<'static, ()>,
    until: Option<Instant>,
}

impl Indicator {
    /// Each message lights the arrow again. Keep the deadline across UART events.
    pub async fn next(&mut self) -> bool {
        if let Some(deadline) = self.until {
            if with_deadline(deadline, self.events.next_message_pure()).await.is_err() {
                self.until = None;
                return false;
            }
        } else {
            self.events.next_message_pure().await;
        }
        self.until = Some(Instant::now() + HOLD);
        true
    }
}
