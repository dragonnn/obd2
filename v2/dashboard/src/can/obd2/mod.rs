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
//! `Obd2Event::SelectSet` is not wired to anything yet — the machine sits in
//! `Sleep` until a producer for the PID-set events is added.

use std::any::TypeId;
use std::error::Error;
use std::time::{Duration, Instant};

use heapless::index_map::FnvIndexMap;
use hsmc::statechart;
use socketcan::id::ERR_MASK_ALL;
use socketcan::nl::CanInterface;
use socketcan::tokio::CanSocket;
use socketcan::{EmbeddedFrame, SocketOptions};
use types::PidError;
use types::pids::PidTrait;

mod charging;
mod ignition_on;
mod request;

use request::{MESSAGE_BUFFER_SIZE, Obd2Error};

pub const INTERFACE: &str = "can0";

/// Reconnect delay after the service stops.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

pub async fn start() {
    log_link();

    loop {
        match serve().await {
            Ok(()) => debug!(interface = INTERFACE, "OBD2 service stopped"),
            Err(error) => warn!(interface = INTERFACE, %error, "OBD2 service failed"),
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

async fn serve() -> Result<(), Box<dyn Error>> {
    let socket = CanSocket::open(INTERFACE)?;

    // Error frames are not delivered unless the socket asks for them, and they
    // are what report bus-off and the error counters.
    if let Err(error) = socket.set_error_mask(ERR_MASK_ALL) {
        warn!(interface = INTERFACE, %error, "Could not enable CAN error frames");
    }

    info!(interface = INTERFACE, "OBD2 socket open");

    let ctx = Obd2Context { obd2: Obd2::new(socket) };
    let mut machine = Obd2State::new(ctx);
    machine.run().await?;
    // `into_context()` still works after the run loop exits cleanly.
    let _ctx = machine.into_context();
    Ok(())
}

/// Log what the kernel reports about the interface. This shows once at startup
/// that the link really is Classical CAN at the expected bitrate, and keeps
/// netlink read failures non-fatal so a missing report never stops the socket.
fn log_link() {
    let Ok(interface) = CanInterface::open(INTERFACE) else {
        warn!(interface = INTERFACE, "Could not query the CAN interface");
        return;
    };

    let bitrate = interface.bit_rate().ok().flatten().unwrap_or_default();
    let fd = interface
        .ctrlmodes()
        .ok()
        .flatten()
        .is_some_and(|modes| modes.has_mode(socketcan::CanCtrlMode::Fd));
    let state = interface.state().ok().flatten();

    info!(interface = INTERFACE, bitrate, fd, ?state, "CAN link");
}

pub struct Obd2 {
    socket: CanSocket,

    obd2_message_buffer: heapless::Vec<u8, MESSAGE_BUFFER_SIZE>,
    obd2_pid_errors: FnvIndexMap<TypeId, usize, 32>,
    obd2_pid_errors_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods_disable: bool,
}

impl Obd2 {
    pub fn new(socket: CanSocket) -> Self {
        Self {
            socket,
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

    pub async fn request_type<P: PidTrait>(&mut self) -> Result<P, Obd2Error> {
        let request = P::request();
        let request =
            socketcan::CanFrame::new(request.id(), request.data()).ok_or(Obd2Error::Parse)?;

        let obd2_data = self.request(&request).await?;

        let pid = P::from_bytes(obd2_data)?;
        Ok(pid)
    }

    pub async fn handle_type<P: PidTrait + 'static>(&mut self) -> bool {
        if !self.obd2_pid_errors.is_empty() && self.obd2_pid_errors.iter().all(|(_, errors)| *errors >= 10) {
            warn!("too many errors, clearing errors");
            self.obd2_pid_errors.clear();
        }

        let type_id = TypeId::of::<P>();
        if let Some(period) = P::period() {
            if !self.obd2_pid_periods_disable {
                if let Some(last_time) = self.obd2_pid_periods.get(&type_id).copied() {
                    if last_time.elapsed() < period {
                        return true;
                    }
                }
                self.obd2_pid_periods.insert(type_id, Instant::now()).ok();
            }
        }
        let mut errors = self.obd2_pid_errors.get(&type_id).copied().unwrap_or(0);
        let pid_type = std::any::type_name::<P>();
        let mut ret = false;
        if errors < 10 {
            match tokio::time::timeout(P::timeout(), self.request_type::<P>()).await {
                Ok(Ok(pid_result)) => {
                    // The parsed value is not consumed by the UI yet, same as
                    // upstream where the event is dropped as well.
                    let _pid_event = pid_result.into_event();

                    tokio::time::sleep(Duration::from_millis(25)).await;
                    errors = 0;
                    ret = true;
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
            ret = true;
            let cooldown_elapsed = match self.obd2_pid_errors_periods.get(&type_id) {
                Some(last_time) => last_time.elapsed() > P::errors_timeout(),
                None => true,
            };
            if cooldown_elapsed {
                error!(pid = pid_type, "clearing errors for PID after cooldown");
                errors = 0;
            }
            self.obd2_pid_errors_periods.insert(type_id, Instant::now()).ok();
        }

        self.obd2_pid_errors.insert(type_id, errors).ok();
        ret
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
#[allow(dead_code)] // wired once a producer of PID-set events exists
pub enum Obd2PidSets {
    IgnitionOn,
    Charging,
    None,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // wired once a producer of PID-set events exists
pub enum Obd2Event {
    SelectSet(Obd2PidSets),
}

pub struct Obd2Context {
    obd2: Obd2,
}

statechart! {
    Obd2State {
        context: Obd2Context;
        events: Obd2Event;
        default(IgnitionOn);

        on(SelectSet(Obd2PidSets::IgnitionOn)) => IgnitionOn;
        on(SelectSet(Obd2PidSets::Charging)) => Charging;
        on(SelectSet(Obd2PidSets::None)) => Sleep;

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
    }
}

impl Obd2StateSleepActions for Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.sleep().await;
    }
}
