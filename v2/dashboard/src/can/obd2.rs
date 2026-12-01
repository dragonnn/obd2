//! OBD2 bus access on `can0`.
//!
//! The `S14can0` init script already brings the interface up as Classical CAN
//! at 500 kbit/s with automatic bus-off recovery, so this module only opens a
//! raw socket on top of it. A raw socket carries single CAN frames; the
//! ISO 15765-2 (ISO-TP) segmentation that OBD-II diagnostics use on top of
//! those frames is a separate layer and is not done here yet.

use std::error::Error;
use std::time::Duration;

use socketcan::id::ERR_MASK_ALL;
use socketcan::nl::CanInterface;
use socketcan::tokio::CanSocket;
use socketcan::{CanFrame, SocketOptions};

const INTERFACE: &str = "can0";
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

pub async fn start() {
    log_link();

    loop {
        match serve().await {
            Ok(()) => debug!(interface = INTERFACE, "CAN connection closed"),
            Err(error) => warn!(interface = INTERFACE, %error, "CAN disconnected"),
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

    info!(interface = INTERFACE, "CAN socket open");

    loop {
        match socket.read_frame().await? {
            CanFrame::Error(frame) => {
                let error = frame.into_error();
                warn!(interface = INTERFACE, %error, "CAN bus error");
            }
            frame => debug!(interface = INTERFACE, "{:X}", frame),
        }
    }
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
