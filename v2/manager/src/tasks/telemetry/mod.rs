// PID collection runs even while the reporting state machine is idle.
use core::future::{pending, poll_fn};

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, mutex::Mutex};
use embassy_time::{Duration as TimeDuration, Instant, Timer};
use hsmc::{Duration, statechart};
pub use store::Source;
use store::{PendingPidReports, PidReports};
pub use temperature::TemperatureControl;
use types::{Pid, PidError, PidKind, State, TxFrame};

use crate::prelude::{Obd2RefreshReceiver, RadioSender, radio_event_sender, subscribe_to_obd2_refreshes};

pub mod store;
pub mod temperature;

const HEARTBEAT: Duration = Duration::from_secs(60);
const DRIVING_INTERVAL: Duration = Duration::from_secs(15);
const CHARGING_INTERVAL: Duration = Duration::from_secs(30);
const PARKED_INTERVAL: Duration = Duration::from_secs(60);
const FRAME_GAP: TimeDuration = TimeDuration::from_millis(25);

static STORE: Mutex<CriticalSectionRawMutex, PidReports> = Mutex::new(PidReports::new());

/// Read a sample from either PID source without consuming its pending radio report.
pub async fn get_pid(kind: PidKind) -> Option<(Pid, Instant)> {
    STORE.lock().await.get(kind).map(|r| (r.pid.clone(), r.observed_at))
}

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

    pub async fn send_error(&self, error: PidError) {
        self.store.lock().await.record_error(error);
    }
}

#[derive(Debug, Clone)]
pub enum TelemetryEvent {
    CarState(State),
    SendNow,
    RadioQueueReady,
}

pub struct TelemetryContext {
    temperature: TemperatureControl,
    radio_event_sender: RadioSender,
    obd2_refreshes: Obd2RefreshReceiver,
    flushed_in_mode: bool,
    state: Option<State>,
    state_pending: bool,
    flush: Option<Flush>,
}

struct Flush {
    pending: PendingPidReports,
    temperature: Option<f32>,
    shutdown_pending: bool,
    started_at: Instant,
    next_frame: Instant,
}

impl Flush {
    fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.temperature.is_none() && !self.shutdown_pending
    }
}

statechart! {
    Telemetry {
        context: TelemetryContext;
        events: TelemetryEvent;
        default(Idle);

        during: wait_for_radio_queue(radio_event_sender, state_pending, flush);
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
            entry: start_sampling;
            during: wait_for_pid_refresh(obd2_refreshes, flushed_in_mode);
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
            entry: final_flush;
        }
    }
}

async fn wait_for_pid_refresh(refreshes: &mut Obd2RefreshReceiver, flushed_in_mode: &mut bool) -> TelemetryEvent {
    if *flushed_in_mode {
        return pending().await;
    }
    refreshes.changed().await;
    TelemetryEvent::SendNow
}

// Wait outside the actions so a new car state can preempt a paced or blocked flush.
async fn wait_for_radio_queue(
    radio_event_sender: &mut RadioSender,
    state_pending: &mut bool,
    flush: &mut Option<Flush>,
) -> TelemetryEvent {
    if !*state_pending {
        let Some(flush) = flush else { return pending().await };
        if flush.next_frame > Instant::now() {
            Timer::at(flush.next_frame).await;
        }
    }
    poll_fn(|cx| radio_event_sender.poll_ready_to_send(cx)).await;
    TelemetryEvent::RadioQueueReady
}

impl TelemetryActions for TelemetryActionContext<'_> {
    async fn set_pending_state(&mut self) {
        let Some(TelemetryEvent::CarState(state)) = self.triggering_event() else { unreachable!() };
        if self.state.as_ref() != Some(state) {
            // Ignore refreshes from the previous mode, including changes within Parked.
            self.obd2_refreshes.try_changed();
            self.flushed_in_mode = false;
        }
        self.state = Some(state.clone());
        self.state_pending = true;
    }

    async fn queue_next_frame(&mut self) {
        let output = self.radio_event_sender;
        if self.state_pending {
            if let Some(state) = &self.state {
                self.state_pending = output.try_send(TxFrame::State(state.clone())).is_err();
            }
        } else if let Some(flush) = &mut self.flush {
            if !flush.pending.is_empty() {
                STORE.lock().await.queue_next_frame(&mut flush.pending, output.into());
            } else if let Some(celsius) = flush.temperature {
                if output.try_send(TxFrame::Temperature(celsius)).is_ok() {
                    info!("telemetry queued die temperature average {} C", celsius);
                    flush.temperature = None;
                }
            } else if flush.shutdown_pending {
                flush.shutdown_pending = output.try_send(TxFrame::Shutdown).is_err();
            }
            if flush.is_empty() {
                info!("telemetry flush queued in {} ms", flush.started_at.elapsed().as_millis());
                self.flush = None;
            } else {
                flush.next_frame = Instant::now() + FRAME_GAP;
            }
        }
    }
}

impl TelemetryContext {
    fn new(radio_event_sender: RadioSender) -> Self {
        Self {
            temperature: TemperatureControl::new(),
            radio_event_sender,
            obd2_refreshes: subscribe_to_obd2_refreshes(),
            flushed_in_mode: false,
            state: None,
            state_pending: false,
            flush: None,
        }
    }

    async fn start_flush(&mut self) {
        // The first periodic deadline closes the early-flush window.
        self.flushed_in_mode = true;
        if self.flush.is_none() {
            self.refresh_flush().await;
        }
    }

    async fn refresh_flush(&mut self) {
        let started_at = self.flush.as_ref().map_or_else(Instant::now, |flush| flush.started_at);
        // Already queued readings are marked clean. Include any new kinds that
        // arrived while the previous flush was waiting for radio queue space.
        let pending = STORE.lock().await.pending_reports();
        let shutdown_pending = matches!(self.state, Some(State::Shutdown(_)));
        // An empty OBD2 cycle must leave the early flush available for the first successful poll.
        if !self.flushed_in_mode && pending.is_empty() && !shutdown_pending {
            return;
        }
        let flush = Flush {
            pending,
            temperature: self.temperature.get(),
            shutdown_pending,
            started_at,
            next_frame: Instant::now() + FRAME_GAP,
        };
        self.flush = (!flush.is_empty()).then_some(flush);
        self.flushed_in_mode = true;
    }
}

impl TelemetryIdleActions for TelemetryActionContext<'_> {
    async fn on_enter(&mut self) {
        info!("telemetry waiting for car state");
    }
}

impl TelemetryReportingActions for TelemetryActionContext<'_> {
    async fn start_sampling(&mut self) {
        // A wakeup cancels a disconnect still waiting for radio queue space.
        if let Some(flush) = &mut self.flush {
            flush.shutdown_pending = false;
            if flush.is_empty() {
                self.flush = None;
            }
        }
        self.temperature.start();
    }

    async fn heartbeat(&mut self) {
        self.state_pending = true;
    }

    async fn flush(&mut self) {
        self.refresh_flush().await;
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
    async fn final_flush(&mut self) {
        self.refresh_flush().await;
        self.temperature.stop();
    }
}

static EVENTS: Channel<CriticalSectionRawMutex, TelemetryEvent, 8> = Channel::new();

pub fn sender() -> TelemetrySender {
    TelemetrySender::from_channel(&EVENTS)
}

#[embassy_executor::task]
pub async fn run() {
    let mut machine = Telemetry::new(TelemetryContext::new(radio_event_sender()), &EVENTS);
    machine.run().await.unwrap();
}
