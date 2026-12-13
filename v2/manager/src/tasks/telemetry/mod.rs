// PID collection runs even while the reporting state machine is idle.
use core::future::{pending, poll_fn};

use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    channel::{Channel, DynamicSender},
    mutex::Mutex,
};
use embassy_time::{Duration as TimeDuration, Instant, Timer};
use hsmc::{Duration, statechart};
pub use store::Source;
use store::{PendingPidReports, PidReports};
use types::{Pid, PidError, State, TxFrame};

pub mod store;

const HEARTBEAT: Duration = Duration::from_secs(60);
const DRIVING_INTERVAL: Duration = Duration::from_secs(15);
const CHARGING_INTERVAL: Duration = Duration::from_secs(30);
const PARKED_INTERVAL: Duration = Duration::from_secs(60);
const FRAME_GAP: TimeDuration = TimeDuration::from_millis(25);

static STORE: Mutex<CriticalSectionRawMutex, PidReports> = Mutex::new(PidReports::new());

/// Coalesce updates by PID kind without pushing each sample through the HSM queue.
#[derive(Clone, Copy)]
pub struct TelemetryUpdatePidSender {
    source: Source,
    store: &'static Mutex<CriticalSectionRawMutex, PidReports>,
}

pub fn update_pid_sender(source: Source) -> TelemetryUpdatePidSender {
    TelemetryUpdatePidSender { source, store: &STORE }
}

impl TelemetryUpdatePidSender {
    pub async fn send(&self, pid: Pid) {
        self.store.lock().await.update(self.source, pid);
    }
}

#[allow(dead_code)]
pub async fn record_error(error: PidError) {
    STORE.lock().await.record_error(error);
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // No car-state or manual flush producer in the draft.
pub enum TelemetryEvent {
    CarState(State),
    SendNow,
    RadioQueueReady,
}

#[derive(Default)]
pub struct TelemetryContext {
    output: Option<DynamicSender<'static, TxFrame>>,
    state: Option<State>,
    state_pending: bool,
    flush: Option<Flush>,
}

struct Flush {
    pending: PendingPidReports,
    next_frame: Instant,
}

statechart! {
    Telemetry {
        context: TelemetryContext;
        events: TelemetryEvent;
        default(Idle);

        during: wait_for_radio_queue(output, state_pending, flush);
        on(RadioQueueReady) => queue_next_frame;

        on(CarState(State::IgnitionOn))    => set_pending_state, Driving;
        on(CarState(State::Charging))      => set_pending_state, Charging;
        on(CarState(State::IgnitionOff))   => set_pending_state, Parked;
        on(CarState(State::CheckCharging)) => set_pending_state, Parked;
        on(CarState(State::Shutdown(_)))   => set_pending_state, Shutdown;

        state Idle {
            entry: on_enter;
        }

        state Reporting {
            on(every HEARTBEAT) => heartbeat;
            on(SendNow) => flush;

            state Driving {
                on(every DRIVING_INTERVAL) => flush;
            }

            state Charging {
                on(every CHARGING_INTERVAL) => flush;
            }

            state Parked {
                on(every PARKED_INTERVAL) => flush;
            }
        }

        state Shutdown {
            entry: stop_reporting;
        }
    }
}

// Wait outside the actions so a new car state can preempt a paced or blocked flush.
async fn wait_for_radio_queue(
    output: &mut Option<DynamicSender<'static, TxFrame>>,
    state_pending: &mut bool,
    flush: &mut Option<Flush>,
) -> TelemetryEvent {
    let Some(output) = output else { return pending().await };
    if !*state_pending {
        let Some(flush) = flush else { return pending().await };
        if flush.next_frame > Instant::now() {
            Timer::at(flush.next_frame).await;
        }
    }
    poll_fn(|cx| output.poll_ready_to_send(cx)).await;
    TelemetryEvent::RadioQueueReady
}

impl TelemetryActions for TelemetryActionContext<'_> {
    async fn set_pending_state(&mut self) {
        let Some(TelemetryEvent::CarState(state)) = self.triggering_event() else { unreachable!() };
        self.state = Some(state.clone());
        self.state_pending = true;
    }

    async fn queue_next_frame(&mut self) {
        let Some(output) = self.output else { return };
        if self.state_pending {
            if let Some(state) = &self.state {
                self.state_pending = output.try_send(TxFrame::State(state.clone())).is_err();
            }
        } else if let Some(flush) = &mut self.flush {
            STORE.lock().await.queue_next_frame(&mut flush.pending, output);
            if flush.pending.is_empty() {
                self.flush = None;
            } else {
                flush.next_frame = Instant::now() + FRAME_GAP;
            }
        }
    }
}

impl TelemetryContext {
    async fn start_flush(&mut self) {
        if self.flush.is_some() {
            return;
        }
        let pending = STORE.lock().await.pending_reports();
        if !pending.is_empty() {
            // Leave the first slot for a state heartbeat due on the same tick.
            self.flush = Some(Flush { pending, next_frame: Instant::now() + FRAME_GAP });
        }
    }
}

impl TelemetryIdleActions for TelemetryActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("telemetry waiting for car state");
    }
}

impl TelemetryReportingActions for TelemetryActionContext<'_> {
    async fn heartbeat(&mut self) {
        self.state_pending = true;
    }

    async fn flush(&mut self) {
        self.start_flush().await;
    }
}

impl TelemetryDrivingActions for TelemetryActionContext<'_> {
    async fn flush(&mut self) {
        self.start_flush().await;
    }
}

impl TelemetryChargingActions for TelemetryActionContext<'_> {
    async fn flush(&mut self) {
        self.start_flush().await;
    }
}

impl TelemetryParkedActions for TelemetryActionContext<'_> {
    async fn flush(&mut self) {
        self.start_flush().await;
    }
}

impl TelemetryShutdownActions for TelemetryActionContext<'_> {
    async fn stop_reporting(&mut self) {
        self.flush = None;
        *STORE.lock().await = PidReports::new();
    }
}

static EVENTS: Channel<CriticalSectionRawMutex, TelemetryEvent, 8> = Channel::new();

#[allow(dead_code)]
pub fn sender() -> TelemetrySender {
    TelemetrySender::from_channel(&EVENTS)
}

#[embassy_executor::task]
pub async fn run() {
    let mut machine = Telemetry::new(TelemetryContext::default(), &EVENTS);
    machine.run().await.unwrap();
}
