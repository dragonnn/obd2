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
use socketcan::tokio::CanSocket;
use socketcan::{EmbeddedFrame, SocketOptions};
use strum::IntoEnumIterator;
use types::PidError;
use types::pids::PidTrait;
use types::{Obd2Frame, Pid, PidKind};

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
        #[cfg(feature = "board-kms")]
        {
            // The secondary link is optional. Only can0 gates OBD2 polling.
            if let Err(error) = super::link::ensure_up("can1") {
                warn!(%error, "Could not start can1");
            }
            if let Err(error) = super::link::ensure_up(INTERFACE) {
                warn!(interface = INTERFACE, %error, "CAN setup failed, retrying");
                tokio::time::sleep(RECONNECT_DELAY).await;
                continue;
            }
        }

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
    let socket = super::open_socket(INTERFACE)?;

    // Error frames are not delivered unless the socket asks for them, and they
    // are what report bus-off and the error counters.
    if let Err(error) = socket.set_error_mask(ERR_MASK_ALL) {
        warn!(interface = INTERFACE, %error, "Could not enable CAN error frames");
    }

    info!(interface = INTERFACE, "OBD2 socket open");

    let ctx = Obd2Context {
        obd2: Obd2::new(socket),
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

const MAX_PID_ERRORS: u8 = 10;
const PID_GAP: Duration = Duration::from_millis(25);

pub struct Obd2 {
    socket: CanSocket,

    obd2_message_buffer: heapless::Vec<u8, MESSAGE_BUFFER_SIZE>,
    // Consecutive failures and time of the last failed request.
    obd2_pid_errors: FnvIndexMap<TypeId, (u8, Instant), 32>,
    obd2_pid_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods_disable: bool,
}

impl Obd2 {
    pub fn new(socket: CanSocket) -> Self {
        Self {
            socket,
            obd2_message_buffer: heapless::Vec::new(),
            obd2_pid_errors: FnvIndexMap::new(),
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
    ) -> Option<Result<Pid, PidError>> {
        let type_id = TypeId::of::<P>();
        let errors = match self.obd2_pid_errors.get(&type_id) {
            Some(&(count, _)) if count < MAX_PID_ERRORS => count,
            Some(&(_, last_failure)) if last_failure.elapsed() < P::errors_timeout() => {
                return None;
            }
            _ => 0,
        };

        if !self.obd2_pid_periods_disable
            && let Some(period) = P::period()
        {
            if let Some(last_time) = self.obd2_pid_periods.get(&type_id)
                && last_time.elapsed() < period
            {
                return None;
            }
            self.obd2_pid_periods.insert(type_id, Instant::now()).ok();
        }

        let pid_type = std::any::type_name::<P>();
        match tokio::time::timeout(P::timeout(), self.request_type::<P>(raw_frames)).await {
            Ok(Ok(pid)) => {
                self.obd2_pid_errors.swap_remove(&type_id);
                return Some(Ok(pid.into_event()));
            }
            Ok(Err(error)) => error!(pid = pid_type, ?error, "error requesting PID"),
            Err(_) => error!(pid = pid_type, "timeout requesting PID"),
        }

        self.obd2_pid_errors
            .insert(type_id, (errors + 1, Instant::now()))
            .ok();
        Some(Err(P::into_error()))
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
    Custom(CustomRequest),
}

#[derive(Debug, Clone)]
pub struct CustomRequest {
    pub frame: Obd2Frame,
    pub reply: mpsc::Sender<Obd2Frame>,
}

pub struct Obd2Context {
    obd2: Obd2,
    app_context: AppContext,
}

impl Obd2Context {
    async fn poll<P: PidTrait + 'static>(&mut self) {
        if let Some(result) = self.obd2.handle_type::<P>(None).await {
            let success = result.is_ok();
            self.app_context.update_obd2_pid(result, None).await;
            if success {
                tokio::time::sleep(PID_GAP).await;
            }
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
        on(Custom(request: CustomRequest)) => custom;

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

impl Obd2StateActions for Obd2StateActionContext<'_> {
    async fn custom(&mut self, request: CustomRequest) {
        let CustomRequest { frame, reply } = request;
        // A UART reconnect or timeout can invalidate work queued while can0 was down.
        if reply.is_closed() {
            return;
        }
        let can_frame = match frame.request() {
            Ok(request) => request,
            Err(response) => {
                error!(
                    pid = frame.pid,
                    len = frame.data.len(),
                    "Invalid OBD2 request"
                );
                let _ = reply.try_send(response);
                return;
            }
        };
        let read = self.obd2.request(&can_frame, None);
        match tokio::time::timeout(Obd2Frame::REQUEST_TIMEOUT, read).await {
            Ok(Ok(data)) => match frame.response(data) {
                Some(response) => {
                    let _ = reply.try_send(response);
                }
                None => warn!(len = data.len(), "OBD2 response too large"),
            },
            Ok(Err(error)) => warn!(pid = frame.pid, %error, "OBD2 request failed"),
            Err(_) => warn!(pid = frame.pid, "OBD2 request timed out"),
        }
    }
}

impl Obd2StateSleepActions for Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.sleep().await;
    }
}
