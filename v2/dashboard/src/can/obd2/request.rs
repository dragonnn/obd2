//! OBD2 bus access on `can0`.
//!
//! The `S14can0` init script already brings the interface up as Classical CAN
//! at 500 kbit/s with automatic bus-off recovery, so this module only opens a
//! raw socket on top of it. A raw socket carries single CAN frames; the
//! ISO 15765-2 (ISO-TP) segmentation that OBD-II diagnostics use on top of
//! those frames is handled by [`Obd2::request`], ported from the nRF manager.

use std::error::Error;
use std::io;
use std::time::Duration;

use socketcan::id::ERR_MASK_ALL;
use socketcan::nl::CanInterface;
use socketcan::tokio::CanSocket;
use socketcan::{CanFrame, EmbeddedFrame, Id, SocketOptions};

const INTERFACE: &str = "can0";
const RECONNECT_DELAY: Duration = Duration::from_secs(1);
/// Longest ISO-TP message the reassembly buffer accepts, same size as the
/// nRF manager's `heapless::Vec<u8, 4095>`.
const MESSAGE_BUFFER_SIZE: usize = 4095;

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

    Obd2::new(socket).run().await
}

pub struct Obd2 {
    socket: CanSocket,
    obd2_message_buffer: heapless::Vec<u8, MESSAGE_BUFFER_SIZE>,
}

#[derive(Debug)]
pub enum Obd2Error {
    #[allow(dead_code)] // surfaced once callers handle request failures
    Can(io::Error),
    #[allow(dead_code)] // used once the PID parsing is ported
    Parse,
    DataNotFound,
    #[allow(dead_code)] // used once the PID parsing is ported
    FrameToShort,
}

impl From<io::Error> for Obd2Error {
    fn from(error: io::Error) -> Self {
        Self::Can(error)
    }
}

impl Obd2 {
    pub fn new(socket: CanSocket) -> Self {
        Self {
            socket,
            obd2_message_buffer: heapless::Vec::new(),
        }
    }

    /// Drain the bus and log what arrives until the socket fails.
    pub async fn run(&mut self) -> Result<(), Box<dyn Error>> {
        loop {
            match self.socket.read_frame().await? {
                CanFrame::Error(frame) => {
                    let error = frame.into_error();
                    warn!(interface = INTERFACE, %error, "CAN bus error");
                }
                frame => debug!(interface = INTERFACE, "{:X}", frame),
            }
        }
    }

    /// Send one OBD-II request and return the ISO-TP reassembled response.
    ///
    /// Ported from the nRF manager's `Obd2::request`. The MCP2518 FIFO resets
    /// become a drain of the kernel receive queue, and the polled GPIO
    /// interrupt becomes an awaited read: the socket wakes us on every frame,
    /// so the idle timeouts of the MCU port are not needed.
    #[allow(dead_code)] // called once the PID state machine is ported
    pub async fn request(&mut self, request: &CanFrame) -> Result<&[u8], Obd2Error> {
        // Drop frames left over from earlier requests, the closest equivalent
        // of the MCU's reset_rx_fifo/reset_tx_fifo pair.
        loop {
            match self.socket.try_read_frame() {
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error.into()),
            }
        }

        let flow_control = CanFrame::new(request.id(), &[0x30, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00])
            .expect("flow control frame is always valid");
        let request = if request.is_remote_frame() {
            CanFrame::new_remote(request.id(), request.dlc()).expect("remote frame keeps the request id")
        } else {
            CanFrame::new(request.id(), request.data()).expect("request fits in a classic frame")
        };
        self.socket.write_frame(request).await?;
        let mut obd2_message_length = None;
        let mut obd2_message_id = 0;
        let request_id_raw = match request.id() {
            Id::Standard(id) => i32::from(id.as_raw()),
            Id::Extended(id) => id.as_raw() as i32,
        };
        let expected_response_id = request_id_raw + 8;

        let obd2_data: Option<&[u8]>;

        'outer: loop {
            let can_frame = self.socket.read_frame().await?;
            if let CanFrame::Error(_) = can_frame {
                continue;
            }
            let frame_id_raw = match can_frame.id() {
                Id::Standard(id) => i32::from(id.as_raw()),
                Id::Extended(id) => id.as_raw() as i32,
            };
            let payload = can_frame.data();
            let is_expected = if request_id_raw == 0x7DF {
                (0x7E8..=0x7EF).contains(&frame_id_raw)
            } else {
                frame_id_raw == expected_response_id
            };
            if !is_expected {
                warn!(
                    "unexpected CAN ID: {frame_id_raw:#06x}, expected {expected_response_id:#06x}, data: {payload:02x?}"
                );
                continue;
            }

            if payload.is_empty() {
                continue;
            }
            // Keep the eight-byte input used by the existing ISO-TP parser.
            let mut data = [0; 8];
            data[..payload.len()].copy_from_slice(payload);
            let obd2_frame_type = data[0] & 0xF0;

            match obd2_frame_type {
                0x02 | 0x04 | 0x00 => {
                    self.obd2_message_buffer.clear();
                    let _ = self.obd2_message_buffer.extend_from_slice(&data);
                    obd2_data = Some(self.obd2_message_buffer.as_slice());
                    break 'outer;
                }
                0x10 => {
                    self.obd2_message_buffer.clear();
                    obd2_message_length = Some(((data[0] & 0x0F) as usize) << 8 | data[1] as usize);
                    self.socket.write_frame(flow_control).await?;

                    self.obd2_message_buffer
                        .extend_from_slice(&data[2..])
                        .expect("first frame fits the buffer");

                    obd2_message_id = 0;
                }
                0x30 => {
                    let _timeout_ms = data[2];
                }
                0x20 => {
                    if let Some(obd2_message_length) = obd2_message_length {
                        let new_obd2_message_id = data[0] & 0x0F;
                        if new_obd2_message_id == obd2_message_id + 1 {
                            self.obd2_message_buffer
                                .extend_from_slice(&data[1..])
                                .expect("consecutive frame fits the buffer");
                            if self.obd2_message_buffer.len() >= obd2_message_length {
                                obd2_data = Some(self.obd2_message_buffer.as_slice());
                                break 'outer;
                            }
                            obd2_message_id = new_obd2_message_id;
                        } else {
                            error!(
                                "consecutive frame id mismatch: {new_obd2_message_id} != {obd2_message_id}"
                            );
                        }
                    } else {
                        error!("no first frame");
                    }
                }
                _ => {
                    if data[0] == 0x03 {
                        self.obd2_message_buffer.clear();
                        if self.obd2_message_buffer.extend_from_slice(&data).is_err() {
                            error!("frame too long for buffer");
                        }
                        obd2_data = Some(self.obd2_message_buffer.as_slice());
                        break 'outer;
                    } else {
                        error!("unknown frame: {obd2_frame_type:#04x} {payload:02x?}");
                    }
                }
            }
        }

        if let Some(obd2_data) = obd2_data {
            Ok(obd2_data)
        } else {
            error!("no obd2_data found");
            Err(Obd2Error::DataNotFound)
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
