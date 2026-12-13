use defmt::Format;
use embassy_time::{Duration, Instant, Timer};
use types::State;

use super::{CarEvent, CarShutdownActionContext, CarShutdownActions};
use crate::prelude::{EinkCarState, EinkEvent, Obd2Event, Obd2PidSets, TelemetryEvent};

#[derive(Debug, Clone, Format)]
pub enum ShutdownEvent {
    Requested(ShutdownRequest),
    Elapsed,
}

#[derive(Debug, Clone, Format)]
pub struct ShutdownRequest {
    pub(super) duration: Duration,
    pub(super) timeout: Duration,
    pub(super) reason: &'static str,
}

pub struct ShutdownContext {
    deadline: Instant,
}

impl Default for ShutdownContext {
    fn default() -> Self {
        Self { deadline: Instant::MIN }
    }
}

impl ShutdownContext {
    pub(super) async fn wait_for_deadline(&self) -> CarEvent {
        Timer::at(self.deadline).await;
        CarEvent::Shutdown(ShutdownEvent::Elapsed)
    }
}

impl CarShutdownActions for CarShutdownActionContext<'_> {
    async fn on_enter(&mut self) {
        crate::tasks::radio::keep_on(false);
        let Some(CarEvent::Shutdown(ShutdownEvent::Requested(request))) = self.triggering_event() else {
            unreachable!("Shutdown requires a shutdown request");
        };

        let duration = request.duration;
        self.local.deadline = Instant::now() + duration;
        info!(
            "entering Shutdown for {} min after a {} s timeout ({=str})",
            request.duration.as_secs() / 60,
            request.timeout.as_secs(),
            request.reason
        );
        self.obd2_event_sender.send(Obd2Event::SelectSet(Obd2PidSets::None)).await.ok();
        self.telemetry_event_sender.send(TelemetryEvent::CarState(State::Shutdown(duration.into()))).await.ok();
        self.eink_event_sender.send(EinkEvent::CarState(EinkCarState::Shutdown)).await.ok();
    }
}
