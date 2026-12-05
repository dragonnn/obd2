//! OBD2 PID polling on `can0`, ported from the nRF manager.
//!
//! The state machine is the same hsmc statechart as on the MCU, but driven by
//! tokio instead of Embassy: `std::time::Instant` replaces `embassy_time::
//! Instant`, `tokio::time::timeout` replaces `with_timeout`, and the machine
//! runs as a plain tokio task on the dashboard runtime.
//!
//! The physical sleep/wake of the MCU's MCP2518 has no socketcan equivalent
//! (the kernel owns the link), so those are log-only stubs for now.
//!
//! PID-set selections from the dashboard are forwarded to the running state machine.

use std::any::TypeId;
use std::error::Error;
use std::time::{Duration, Instant};

use heapless::index_map::FnvIndexMap;
use hsmc::statechart;
use socketcan::id::ERR_MASK_ALL;
use socketcan::nl::CanInterface;
use socketcan::tokio::CanSocket;
use socketcan::{EmbeddedFrame, SocketOptions};
use strum::IntoEnumIterator;
use tokio::sync::broadcast;
use types::PidError;
use types::pids::PidTrait;
use types::{Pid, PidKind};

mod charging;
mod debug;
mod ignition_on;
mod request;

use crate::prelude::*;
use request::{MESSAGE_BUFFER_SIZE, Obd2Error};

pub const INTERFACE: &str = "can0";

/// Reconnect delay after the service stops.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

pub async fn start(
    app_context: AppContext,
    mut obd2_pids_events: mpsc::UnboundedReceiver<Obd2Event>,
) {
    loop {
        match serve(app_context.clone(), &mut obd2_pids_events).await {
            Ok(()) => debug!(interface = INTERFACE, "OBD2 service stopped"),
            Err(error) => warn!(interface = INTERFACE, %error, "OBD2 service failed"),
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

async fn serve(
    app_context: AppContext,
    obd2_pids_events: &mut mpsc::UnboundedReceiver<Obd2Event>,
) -> Result<(), Box<dyn Error>> {
    let socket = CanSocket::open(INTERFACE)?;

    // Error frames are not delivered unless the socket asks for them, and they
    // are what report bus-off and the error counters.
    if let Err(error) = socket.set_error_mask(ERR_MASK_ALL) {
        warn!(interface = INTERFACE, %error, "Could not enable CAN error frames");
    }

    info!(interface = INTERFACE, "OBD2 socket open");

    let ctx = Obd2Context {
        obd2: Obd2::new(socket, app_context.obd2_pid_updates.clone()),
        app_context,
    };
    let mut machine = Obd2State::new(ctx);
    let sender = machine.sender();
    let run = machine.run();
    tokio::pin!(run);

    let result = loop {
        tokio::select! {
            result = &mut run => break result,
            event = obd2_pids_events.recv() => match event {
                Some(event) => sender.send(event)?,
                None => break run.await,
            },
        }
    };
    result?;
    Ok(())
}

pub struct Obd2 {
    socket: CanSocket,
    pid_updates: broadcast::Sender<Pid>,

    obd2_message_buffer: heapless::Vec<u8, MESSAGE_BUFFER_SIZE>,
    obd2_pid_errors: FnvIndexMap<TypeId, usize, 32>,
    obd2_pid_errors_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods_disable: bool,
}

impl Obd2 {
    pub fn new(socket: CanSocket, pid_updates: broadcast::Sender<Pid>) -> Self {
        Self {
            socket,
            pid_updates,
            obd2_message_buffer: heapless::Vec::new(),
            obd2_pid_errors: FnvIndexMap::new(),
            obd2_pid_errors_periods: FnvIndexMap::new(),
            obd2_pid_periods: FnvIndexMap::new(),
            obd2_pid_periods_disable: false,
        }
    }

    pub fn enable_obd2_pid_periods(&mut self) {
        self.obd2_pid_periods_disable = false;
    }

    pub fn disable_obd2_pid_periods(&mut self) {
        self.obd2_pid_periods_disable = true;
    }

    pub fn clear_pid_errors(&mut self) {
        self.obd2_pid_errors.clear();
        self.obd2_pid_errors_periods.clear();
    }

    async fn request_type<P: PidTrait>(
        &mut self,
        raw_frames: Option<&mut Vec<Vec<u8>>>,
    ) -> Result<P, Obd2Error> {
        let request = P::request();
        let request =
            socketcan::CanFrame::new(request.id(), request.data()).ok_or(Obd2Error::Parse)?;

        let obd2_data = self.request(&request, raw_frames).await?;

        let pid = P::from_bytes(obd2_data)?;
        Ok(pid)
    }

    async fn handle_type<P: PidTrait + 'static>(
        &mut self,
        raw_frames: Option<&mut Vec<Vec<u8>>>,
    ) -> Option<Pid> {
        if !self.obd2_pid_errors.is_empty()
            && self.obd2_pid_errors.iter().all(|(_, errors)| *errors >= 10)
        {
            warn!("too many errors, clearing errors");
            self.obd2_pid_errors.clear();
        }

        let type_id = TypeId::of::<P>();
        if let Some(period) = P::period() {
            if !self.obd2_pid_periods_disable {
                if let Some(last_time) = self.obd2_pid_periods.get(&type_id).copied() {
                    if last_time.elapsed() < period {
                        return None;
                    }
                }
                self.obd2_pid_periods.insert(type_id, Instant::now()).ok();
            }
        }
        let mut errors = self.obd2_pid_errors.get(&type_id).copied().unwrap_or(0);
        let pid_type = std::any::type_name::<P>();
        let mut outcome = None;
        if errors < 10 {
            match tokio::time::timeout(P::timeout(), self.request_type::<P>(raw_frames)).await {
                Ok(Ok(pid_result)) => {
                    let pid = pid_result.into_event();
                    let _ = self.pid_updates.send(pid.clone());
                    outcome = Some(pid);

                    tokio::time::sleep(Duration::from_millis(25)).await;
                    errors = 0;
                }
                Ok(Err(error)) => {
                    error!(pid = pid_type, ?error, "error requesting PID");
                    errors += 1;
                }
                Err(_elapsed) => {
                    error!(pid = pid_type, "timeout requesting PID");
                    errors += 1;
                }
            }
        } else {
            let cooldown_elapsed = match self.obd2_pid_errors_periods.get(&type_id) {
                Some(last_time) => last_time.elapsed() > P::errors_timeout(),
                None => true,
            };
            if cooldown_elapsed {
                error!(pid = pid_type, "clearing errors for PID after cooldown");
                errors = 0;
            }
            self.obd2_pid_errors_periods
                .insert(type_id, Instant::now())
                .ok();
        }

        self.obd2_pid_errors.insert(type_id, errors).ok();
        outcome
    }

    /// The kernel owns the CAN link on Linux, so there is no controller
    /// reinitialization to do; keep the shape of the MCU port for now.
    pub async fn reset(&mut self) {
        warn!("obd2 reset (no controller reinitialization on socketcan)");
        self.wake().await;
    }

    pub async fn sleep(&mut self) {
        info!("obd2 can sleep (no-op on socketcan)");
    }

    pub async fn wake(&mut self) {
        info!("obd2 can wake (no-op on socketcan)");
    }
}

impl From<PidError> for Obd2Error {
    fn from(_error: PidError) -> Self {
        Self::Parse
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Obd2PidSets {
    IgnitionOn,
    Charging,
    Debug(PidKind),
    None,
}

impl IntoEnumIterator for Obd2PidSets {
    type Iterator = std::vec::IntoIter<Self>;

    fn iter() -> Self::Iterator {
        // Expand Debug into one selection per PID kind.
        [Self::IgnitionOn, Self::Charging]
            .into_iter()
            .chain(PidKind::iter().map(Self::Debug))
            .chain([Self::None])
            .collect::<Vec<_>>()
            .into_iter()
    }
}

#[derive(Debug, Clone)]
pub enum Obd2Event {
    SelectSet(Obd2PidSets),
}

pub struct Obd2Context {
    obd2: Obd2,
    app_context: AppContext,
}

impl Obd2Context {
    /// Polls `P` and, on a fresh value, replaces it in the shared PID set.
    async fn poll<P: PidTrait + 'static>(&mut self) {
        if let Some(pid) = self.obd2.handle_type::<P>(None).await {
            self.app_context.replace_obd2_pid(pid);
        }
    }
}

statechart! {
    Obd2State {
        context: Obd2Context;
        events: Obd2Event;
        default(IgnitionOn);

        on(SelectSet(Obd2PidSets::IgnitionOn)) => IgnitionOn;
        on(SelectSet(Obd2PidSets::Charging)) => Charging;
        on(SelectSet(Obd2PidSets::None)) => Sleep;
        on(SelectSet(Obd2PidSets::Debug(_))) => Debug;

        state Sleep {
            entry: on_enter;
        }

        state IgnitionOn {
            entry: on_enter;
            on(every Duration::from_millis(110)) => read;
        }

        state Charging {
            entry: on_enter;
            on(every Duration::from_secs(1)) => read;
        }

        state Debug {
            local: debug::DebugContext;
            entry: on_enter;
            on(every Duration::from_secs(1)) => read;
        }
    }
}

impl Obd2StateSleepActions for Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.sleep().await;
    }
}
