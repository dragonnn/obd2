use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal};
use embassy_time::{Duration as TimeDuration, Instant, Timer, with_timeout};
use hsmc::{Duration, statechart};
use postcard_rpc::header::VarSeq;
use protocol::{ControlId, HostProbeTopic, ShutdownRequestTopic};

use super::rpc::{self, RpcSender};
use crate::{
    board::DashboardPower,
    prelude::{EinkEvent, EinkSender, eink_event_sender},
};

pub(super) static ONLINE: Signal<CriticalSectionRawMutex, bool> = Signal::new();

const PROBE_INTERVAL: Duration = Duration::from_secs(1);
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);
const MINIMUM_OFF_TIME: TimeDuration = TimeDuration::from_secs(10);
const SHUTDOWN_POWER_CUT_DELAY: Duration = Duration::from_secs(5);
const MISSED_ECHO_LIMIT: u8 = 10;
const TX_TIMEOUT: TimeDuration = TimeDuration::from_millis(100);
const SHUTDOWN_TIMEOUT: TimeDuration = TimeDuration::from_secs(30);
// The power latch sequence takes at least 15 ms; reserve time for it.
const POWER_CUT_MARGIN: TimeDuration = TimeDuration::from_millis(20);

#[derive(Debug, Clone)]
pub enum DashboardEvent {
    PowerOn,
    PowerOff,
    EchoReply { id: ControlId },
    ShutdownAck { id: ControlId },
    Responsive,
    Unresponsive,
    ShutdownAccepted,
    ShutdownSilent,
    ForceOff,
    OffTimeElapsed,
}

pub struct DashboardContext {
    dashboard_power: DashboardPower,
    rpc_sender: RpcSender,
    eink_event_sender: EinkSender,
    next_id: ControlId,
    pending_echo: Option<ControlId>,
    missed_echoes: u8,
    shutdown_id: Option<ControlId>,
    shutdown_deadline: Instant,
    power_on_allowed_at: Instant,
    pending_power_on: bool,
}

impl DashboardContext {
    fn new(dashboard_power: DashboardPower, rpc_sender: RpcSender) -> Self {
        Self {
            dashboard_power,
            rpc_sender,
            eink_event_sender: eink_event_sender(),
            next_id: 0,
            pending_echo: None,
            missed_echoes: 0,
            shutdown_id: None,
            shutdown_deadline: Instant::MIN,
            power_on_allowed_at: Instant::MIN,
            pending_power_on: false,
        }
    }

    fn report_eink_state(&self, state: DashboardState) {
        // Display refreshes can outlast the dashboard's power and shutdown deadlines.
        let _ = self.eink_event_sender.try_send(EinkEvent::DashboardState(state));
    }

    fn fresh_id(&mut self) -> ControlId {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    fn missed_echo(&mut self) -> bool {
        if self.pending_echo.take().is_some() {
            self.missed_echoes = self.missed_echoes.saturating_add(1);
        }
        self.missed_echoes >= MISSED_ECHO_LIMIT
    }

    fn accept_echo(&mut self, id: ControlId) -> bool {
        if self.pending_echo != Some(id) {
            return false;
        }
        self.pending_echo = None;
        self.missed_echoes = 0;
        true
    }

    async fn probe(&mut self, timeout: TimeDuration) {
        let id = self.fresh_id();
        self.pending_echo = Some(id);
        if !matches!(
            with_timeout(timeout, self.rpc_sender.publish::<HostProbeTopic>(VarSeq::Seq4(id as i32), &id),).await,
            Ok(Ok(()))
        ) {
            warn!("Dashboard echo probe could not be sent");
        }
    }

    async fn request_shutdown(&mut self, timeout: TimeDuration) {
        let id = self.shutdown_id.unwrap();
        if !matches!(
            with_timeout(timeout, self.rpc_sender.publish::<ShutdownRequestTopic>(VarSeq::Seq4(id as i32), &id),).await,
            Ok(Ok(()))
        ) {
            warn!("Dashboard shutdown request could not be sent");
        }
    }

    fn shutdown_tx_budget(&self) -> Option<TimeDuration> {
        let now = Instant::now();
        (now < self.shutdown_deadline).then(|| core::cmp::min(TX_TIMEOUT, self.shutdown_deadline - now))
    }

    async fn cut_power(&mut self) {
        self.pending_echo = None;
        self.shutdown_id = None;
        self.dashboard_power.power_off().await;
        self.power_on_allowed_at = Instant::now() + MINIMUM_OFF_TIME;
        rpc::stop().await;
    }
}

statechart! {
    Dashboard {
        context: DashboardContext;
        events: DashboardEvent;
        default(AwaitPowerRequest);

        state AwaitPowerRequest {
            entry: report_state;
            on(PowerOn) => PowerOn;
            on(PowerOff) => initialize_power_off;
            on(PowerOff) => ReadyToPowerOn;
        }

        state PowerOff {
            entry: report_state;
            default(CutPower);
            on(PowerOn) => defer_power_on;
            on(PowerOff) => cancel_power_on;

            state CutPower {
                entry: power_off;
                default(MinimumOffTime);
            }

            state MinimumOffTime {
                entry: report_state;
                during: minimum_off_time(power_on_allowed_at);
                on(OffTimeElapsed) => ReadyToPowerOn;
            }

            state ReadyToPowerOn {
                entry: replay_power_on;
                on(PowerOn) => PowerOn;
            }
        }

        state PowerOn {
            default(Starting);
            on(PowerOff) => Stopping;

            state Starting {
                entry: power_on;
                on(every PROBE_INTERVAL) => probe_boot;
                on(after BOOT_TIMEOUT) => Retry;
                on(EchoReply { id: ControlId }) => check_boot_echo;
                on(Responsive) => Online;
            }

            state Online {
                entry: send_first_probe;
                exit: stop_forwarding;
                on(every PROBE_INTERVAL) => check_health;
                on(EchoReply { id: ControlId }) => check_echo;
                on(Unresponsive) => Retry;
            }

            state Retry {
                entry: power_off;
                during: minimum_off_time(power_on_allowed_at);
                on(OffTimeElapsed) => Starting;
                on(PowerOff) => MinimumOffTime;
            }
        }

        state Stopping {
            entry: begin_shutdown;
            during: shutdown_timeout(shutdown_deadline);
            default(AwaitShutdownAck);
            on(ForceOff) => PowerOff;
            on(PowerOn) => defer_power_on;
            on(PowerOff) => cancel_power_on;

            state AwaitShutdownAck {
                entry: report_state;
                on(every PROBE_INTERVAL) => resend_shutdown;
                on(ShutdownAck { id: ControlId }) => check_shutdown_ack;
                on(ShutdownAccepted) => PingUntilSilent;
            }

            state PingUntilSilent {
                entry: send_first_probe;
                on(every PROBE_INTERVAL) => check_shutdown_health;
                on(EchoReply { id: ControlId }) => check_echo;
                on(ShutdownSilent) => WaitBeforePowerOff;
            }

            state WaitBeforePowerOff {
                entry: report_state;
                on(after SHUTDOWN_POWER_CUT_DELAY) => PowerOff;
            }
        }
    }
}

impl DashboardAwaitPowerRequestActions for DashboardActionContext<'_> {
    async fn report_state(&mut self) {
        self.report_eink_state(DashboardState::AwaitPowerRequest);
    }

    async fn initialize_power_off(&mut self) {
        // The latch can retain power across an nRF reset.
        self.dashboard_power.power_off().await;
        info!("Dashboard power off");
    }
}

impl DashboardPowerOffActions for DashboardActionContext<'_> {
    async fn report_state(&mut self) {
        self.report_eink_state(DashboardState::PowerOff);
    }

    async fn defer_power_on(&mut self) {
        self.pending_power_on = true;
    }

    async fn cancel_power_on(&mut self) {
        self.pending_power_on = false;
    }
}

impl DashboardCutPowerActions for DashboardActionContext<'_> {
    async fn power_off(&mut self) {
        self.report_eink_state(DashboardState::CutPower);
        self.cut_power().await;
        info!("Dashboard power off");
    }
}

impl DashboardMinimumOffTimeActions for DashboardActionContext<'_> {
    async fn report_state(&mut self) {
        self.report_eink_state(DashboardState::MinimumOffTime);
    }
}

impl DashboardReadyToPowerOnActions for DashboardActionContext<'_> {
    async fn replay_power_on(&mut self) {
        self.report_eink_state(DashboardState::ReadyToPowerOn);
        if core::mem::take(&mut self.pending_power_on) {
            self.emit(DashboardEvent::PowerOn).unwrap();
        }
    }
}

impl DashboardStartingActions for DashboardActionContext<'_> {
    async fn power_on(&mut self) {
        self.report_eink_state(DashboardState::Starting);
        self.pending_echo = None;
        self.missed_echoes = 0;
        rpc::start().await;
        self.dashboard_power.power_on().await;
        info!("Dashboard power on; waiting for echo replies");
        self.probe(TX_TIMEOUT).await;
    }

    async fn probe_boot(&mut self) {
        self.missed_echo();
        self.probe(TX_TIMEOUT).await;
    }

    async fn check_boot_echo(&mut self, id: ControlId) {
        if self.accept_echo(id) {
            info!("Dashboard echo confirmed");
            self.emit(DashboardEvent::Responsive).unwrap();
        }
    }
}

impl DashboardOnlineActions for DashboardActionContext<'_> {
    async fn send_first_probe(&mut self) {
        ONLINE.signal(true);
        self.report_eink_state(DashboardState::Online);
        self.probe(TX_TIMEOUT).await;
    }

    async fn stop_forwarding(&mut self) {
        ONLINE.signal(false);
    }

    async fn check_health(&mut self) {
        if self.missed_echo() {
            warn!("Dashboard echo timed out; cycling power");
            self.emit(DashboardEvent::Unresponsive).unwrap();
        } else {
            self.probe(TX_TIMEOUT).await;
        }
    }

    async fn check_echo(&mut self, id: ControlId) {
        self.accept_echo(id);
    }
}

impl DashboardRetryActions for DashboardActionContext<'_> {
    async fn power_off(&mut self) {
        self.report_eink_state(DashboardState::Retry);
        self.cut_power().await;
        warn!("Dashboard off; retrying after 5 seconds");
    }
}

impl DashboardStoppingActions for DashboardActionContext<'_> {
    async fn begin_shutdown(&mut self) {
        self.report_eink_state(DashboardState::Stopping);
        self.shutdown_deadline = Instant::now() + SHUTDOWN_TIMEOUT - POWER_CUT_MARGIN;
        self.pending_echo = None;
        let id = self.fresh_id();
        self.shutdown_id = Some(id);
        info!("Requesting Dashboard shutdown");
        self.request_shutdown(TX_TIMEOUT).await;
    }

    async fn defer_power_on(&mut self) {
        self.pending_power_on = true;
    }

    async fn cancel_power_on(&mut self) {
        self.pending_power_on = false;
    }
}

impl DashboardAwaitShutdownAckActions for DashboardActionContext<'_> {
    async fn report_state(&mut self) {
        self.report_eink_state(DashboardState::AwaitShutdownAck);
    }

    async fn resend_shutdown(&mut self) {
        if let Some(budget) = self.shutdown_tx_budget() {
            self.request_shutdown(budget).await;
        }
    }

    async fn check_shutdown_ack(&mut self, id: ControlId) {
        if self.shutdown_id == Some(id) {
            info!("Dashboard shutdown acknowledged; probing until silent");
            self.emit(DashboardEvent::ShutdownAccepted).unwrap();
        }
    }
}

impl DashboardPingUntilSilentActions for DashboardActionContext<'_> {
    async fn send_first_probe(&mut self) {
        self.report_eink_state(DashboardState::PingUntilSilent);
        self.pending_echo = None;
        self.missed_echoes = 0;
        if let Some(budget) = self.shutdown_tx_budget() {
            self.probe(budget).await;
        }
    }

    async fn check_shutdown_health(&mut self) {
        if self.missed_echo() {
            info!("Dashboard stopped replying; waiting before cutting power");
            self.emit(DashboardEvent::ShutdownSilent).unwrap();
        } else if let Some(budget) = self.shutdown_tx_budget() {
            self.probe(budget).await;
        }
    }

    async fn check_echo(&mut self, id: ControlId) {
        self.accept_echo(id);
    }
}

impl DashboardWaitBeforePowerOffActions for DashboardActionContext<'_> {
    async fn report_state(&mut self) {
        self.report_eink_state(DashboardState::WaitBeforePowerOff);
    }
}

async fn shutdown_timeout(deadline: &mut Instant) -> DashboardEvent {
    // An absolute deadline survives during-future cancellation on other events.
    Timer::at(*deadline).await;
    DashboardEvent::ForceOff
}

async fn minimum_off_time(power_on_allowed_at: &mut Instant) -> DashboardEvent {
    Timer::at(*power_on_allowed_at).await;
    DashboardEvent::OffTimeElapsed
}

pub const QN: usize = 8;
pub static EVENT_CHAN: Channel<CriticalSectionRawMutex, DashboardEvent, QN> = Channel::new();

pub fn sender() -> DashboardSender {
    DashboardSender::from_channel(&EVENT_CHAN)
}

#[embassy_executor::task]
pub async fn run(dashboard_power: DashboardPower, rpc_sender: RpcSender) {
    let mut machine = Dashboard::new(DashboardContext::new(dashboard_power, rpc_sender), &EVENT_CHAN);
    machine.run().await.unwrap();
}
