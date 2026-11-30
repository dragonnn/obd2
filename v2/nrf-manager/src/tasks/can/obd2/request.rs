use embedded_can::{Frame, Id};
use mcp251xfd::ReceivedFrame;
use nrf_manager::board::CanError;
use types::pids::CanFrame;

use crate::tasks::can::obd2::Obd2Error;

impl super::Obd2 {
    async fn request<'a>(&'a mut self, request: &CanFrame) -> Result<&'a [u8], super::Obd2Error> {
        self.can.reset_rx_fifo().await?;
        let flow_control = unwrap!(Frame::new(
            request.id(),
            &[0x30, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]
        ));
        let request = unwrap!(if request.is_remote_frame() {
            Frame::new_remote(request.id(), request.dlc())
        } else {
            Frame::new(request.id(), request.data())
        });
        self.can.transmit(&request).await?;
        //info!("obd2 request sent");
        let obd2_data: Option<&[u8]>;
        let mut obd2_message_length = None;
        let mut obd2_message_id = 0;
        let request_id_raw = match request.id() {
            Id::Standard(id) => i32::from(id.as_raw()),
            Id::Extended(id) => id.as_raw() as i32,
        };
        let expected_response_id = request_id_raw + 8;

        let mut got_any_valid_frame = false;

        'outer: loop {
            loop {
                let rx = match self.can.receive().await {
                    Ok(rx) => rx,
                    Err(CanError::RxFifoEmpty) => break,
                    Err(error) => return Err(error.into()),
                };
                let ReceivedFrame::Classic(can_frame) = rx.frame else {
                    continue;
                };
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
                        "unexpected CAN ID: {=i32:#06x}, expected {=i32:#06x}, data: {=[u8]:#04x}",
                        frame_id_raw, expected_response_id, payload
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
                        //internal_debug!("single frame {:x?}", data);
                        self.obd2_message_buffer.clear();
                        let _ = self.obd2_message_buffer.extend_from_slice(&data);
                        obd2_data = Some(self.obd2_message_buffer.as_slice());
                        got_any_valid_frame = true;
                        break 'outer;
                    }
                    0x10 => {
                        self.obd2_message_buffer.clear();
                        obd2_message_length =
                            Some(((data[0] & 0x0F) as usize) << 8 | data[1] as usize);
                        //internal_debug!("first frame {:x?}", data);
                        self.can.transmit(&flow_control).await?;

                        unwrap!(self.obd2_message_buffer.extend_from_slice(&data[2..]).ok());

                        got_any_valid_frame = true;

                        obd2_message_id = 0;
                    }
                    0x30 => {
                        let _timeout_ms = data[2];
                        got_any_valid_frame = true;
                    }
                    0x20 => {
                        //internal_debug!("consecutive frame {:x?}", data);
                        if let Some(obd2_message_length) = obd2_message_length {
                            let new_obd2_message_id = data[0] & 0x0F;
                            if new_obd2_message_id == obd2_message_id + 1 {
                                unwrap!(
                                    self.obd2_message_buffer.extend_from_slice(&data[1..]).ok()
                                );
                                //unwrap!(self.obd2_message_buffer.extend_from_slice(&data));
                                if self.obd2_message_buffer.len() >= obd2_message_length {
                                    //self.obd2_message_buffer.truncate(obd2_message_length);
                                    obd2_data = Some(self.obd2_message_buffer.as_slice());
                                    //info!("got last consecutive frame: {}", new_obd2_message_id);
                                    break 'outer;
                                }
                                got_any_valid_frame = true;
                                obd2_message_id = new_obd2_message_id;
                            } else {
                                error!(
                                    "consecutive frame id mismatch: {} != {}",
                                    new_obd2_message_id, obd2_message_id
                                );
                            }
                        } else {
                            error!("no first frame");
                        }
                    }
                    _ => {
                        if data[0] == 0x03 {
                            //internal_debug!("single frame in 0x03 {:x?}", data);
                            self.obd2_message_buffer.clear();
                            if self.obd2_message_buffer.extend_from_slice(&data).is_err() {
                                error!("frame too long for buffer");
                            }
                            obd2_data = Some(self.obd2_message_buffer.as_slice());
                            break 'outer;
                        } else {
                            error!("unknown frame: {} {=[u8]:#04x}", obd2_frame_type, payload);
                        }
                    }
                }
            }
            while embassy_time::with_timeout(
                if got_any_valid_frame {
                    embassy_time::Duration::from_millis(100)
                } else {
                    embassy_time::Duration::from_millis(50)
                },
                self.can.interrupt(),
            )
            .await
            .is_err()
            {}
        }

        if let Some(obd2_data) = obd2_data {
            //info!("obd2 request done");
            Ok(obd2_data)
        } else {
            error!("no obd2_data found");
            Err(Obd2Error::DataNotFound)
        }
    }
}
