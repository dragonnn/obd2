//! ISO 15765-2 (ISO-TP) request/response on top of the raw CAN socket,
//! ported from the nRF manager's `Obd2::request`.

use std::io;

use socketcan::{CanFrame, EmbeddedFrame, Id};

use super::Obd2;

/// Longest ISO-TP message the reassembly buffer accepts, same size as the
/// nRF manager's `heapless::Vec<u8, 4095>`.
pub(super) const MESSAGE_BUFFER_SIZE: usize = 4095;

#[derive(Debug)]
pub enum Obd2Error {
    Can(io::Error),
    Parse,
    DataNotFound,
    #[allow(dead_code)] // kept from the upstream error enum, not constructed yet
    FrameToShort,
}

impl From<io::Error> for Obd2Error {
    fn from(error: io::Error) -> Self {
        Self::Can(error)
    }
}

impl std::fmt::Display for Obd2Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Can(error) => write!(f, "CAN error: {error}"),
            Self::Parse => write!(f, "PID response could not be parsed"),
            Self::DataNotFound => write!(f, "no data found in the response"),
            Self::FrameToShort => write!(f, "response frame too short"),
        }
    }
}

impl std::error::Error for Obd2Error {}

impl Obd2 {
    /// Send one OBD-II request and return the ISO-TP reassembled response.
    ///
    /// Ported from the nRF manager's `Obd2::request`. The MCP2518 FIFO resets
    /// become a drain of the kernel receive queue, and the polled GPIO
    /// interrupt becomes an awaited read: the socket wakes us on every frame,
    /// so the idle timeouts of the MCU port are not needed.
    pub(super) async fn request(
        &mut self,
        request: &CanFrame,
        mut raw_frames: Option<&mut Vec<Vec<u8>>>,
    ) -> Result<&[u8], Obd2Error> {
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
            if let Some(frames) = raw_frames.as_deref_mut() {
                frames.push(payload.to_vec());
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
