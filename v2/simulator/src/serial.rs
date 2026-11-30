use std::{io, path::Path, time::Duration};

use eframe::egui;
use notify::{RecursiveMode, Watcher};
use notify_debouncer_full::{new_debouncer, DebounceEventResult};
use serial2_tokio::SerialPort;
use tokio::sync::mpsc;

use crate::{
    config::{Config, RawResponse},
    pids::PidEntry,
    SharedSimulator,
};

const CONFIG_DIR: &str = "configs";
// Four CAN ID bytes, one DLC byte, eight CAN data bytes, and COBS overhead.
const MAX_ENCODED_REQUEST: usize = 14;

pub async fn run(
    port_path: &Path,
    simulator: &SharedSimulator,
    ctx: &egui::Context,
) -> io::Result<()> {
    let port = SerialPort::open(port_path, 115200)?;
    simulator.lock().unwrap().serial_status = format!("{} · 115200 baud", port_path.display());
    ctx.request_repaint();

    let (updates, mut config_updates) = mpsc::channel(1);
    let watcher = new_debouncer(
        Duration::from_millis(100),
        None,
        move |event: DebounceEventResult| match event {
            Ok(events) => {
                if !events.iter().any(|event| {
                    event.kind.is_create() || event.kind.is_modify() || event.kind.is_remove()
                }) {
                    return;
                }
                let _ = updates.try_send(());
            }
            Err(errors) => log::error!("Config watcher errors: {errors:?}"),
        },
    )
    .and_then(|mut watcher| {
        watcher
            .watcher()
            .watch(Path::new(CONFIG_DIR), RecursiveMode::Recursive)?;
        Ok(watcher)
    });
    if let Err(error) = &watcher {
        log::error!("Could not watch {CONFIG_DIR}: {error}");
    }

    let mut config = Config::default();
    reload_config(&mut config);

    let mut buffer = [0; 512];
    let mut packet = Vec::with_capacity(MAX_ENCODED_REQUEST + 1);
    loop {
        let read = tokio::select! {
            read = port.read(&mut buffer) => read?,
            Some(()) = config_updates.recv() => {
                reload_config(&mut config);
                continue;
            }
        };
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Serial port closed",
            ));
        }

        for &byte in &buffer[..read] {
            if byte != 0 {
                if packet.len() <= MAX_ENCODED_REQUEST {
                    packet.push(byte);
                }
                continue;
            }
            if packet.is_empty() {
                continue;
            }

            if let Some((can_id, message)) = decode_request(&mut packet) {
                let responses = responses_for(
                    &mut simulator.lock().unwrap().pids,
                    &config,
                    can_id,
                    message,
                );
                if let Some(responses) = responses {
                    ctx.request_repaint();
                    for response in responses {
                        port.write_all(&encode_response(&response)).await?;
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                } else {
                    log::debug!("Unhandled CAN ID {can_id:#x} {message:02x?}");
                }
            } else {
                log::warn!("Discarding invalid COBS CAN packet");
            }
            packet.clear();
        }
    }
}

fn reload_config(config: &mut Config) {
    match Config::new() {
        Ok(new_config) => {
            log::info!("Loaded {} RON config files", new_config.configs.len());
            *config = new_config;
        }
        Err(error) => log::error!("Failed to load RON configs: {error}"),
    }
}

fn decode_request(packet: &mut [u8]) -> Option<(u32, &[u8])> {
    if packet.len() > MAX_ENCODED_REQUEST {
        return None;
    }
    let decoded = cobs::decode_in_place(packet).ok()?;
    let [a, b, c, d, length, message @ ..] = &packet[..decoded] else {
        return None;
    };
    if message.len() != usize::from(*length) || *length > 8 {
        return None;
    }
    Some((u32::from_le_bytes([*a, *b, *c, *d]), message))
}

fn encode_response(response: &RawResponse) -> Vec<u8> {
    let mut buffer = Vec::with_capacity(5 + response.message.len());
    buffer.extend_from_slice(&response.can_id.to_le_bytes());
    buffer.push(response.message.len() as u8);
    buffer.extend_from_slice(&response.message);
    let mut encoded = cobs::encode_vec(&buffer);
    encoded.push(0);
    encoded
}

fn responses_for(
    pids: &mut [Vec<PidEntry>],
    config: &Config,
    can_id: u32,
    message: &[u8],
) -> Option<Vec<RawResponse>> {
    if let Some(pid) = pids
        .iter_mut()
        .flatten()
        .find(|pid| pid.matches(can_id, message))
    {
        return Some(pid.respond());
    }

    let request = config.find_request(can_id, message)?;
    log::debug!("Handling RON request {can_id:#x} {message:02x?}");
    Some(
        request
            .response
            .iter()
            .flat_map(|response| response.into_raw_responses())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::pids::{BmsPid, PidTrait};

    #[test]
    fn typed_pid_takes_precedence_even_when_disabled() {
        let config = Config::new().unwrap();
        let mut pids = crate::pids::entries();
        let request = [0x02, 0x01, 0x0d, 0, 0, 0, 0, 0];
        assert!(config.find_request(0x7df, &request).is_some());

        let response = responses_for(&mut pids, &config, 0x7df, &request).unwrap();
        assert_eq!(response.len(), 1);
        assert_eq!(response[0].can_id, 0x7e8);
        assert_eq!(response[0].message, [0x03, 0x41, 0x0d, 0, 0, 0, 0]);

        let speed = pids
            .iter_mut()
            .flatten()
            .find(|pid| pid.matches(0x7df, &request))
            .unwrap();
        assert!(speed.last_requested.take().unwrap().response_enabled);
        speed.enabled = false;
        assert!(responses_for(&mut pids, &config, 0x7df, &request)
            .unwrap()
            .is_empty());
        assert!(
            responses_for(&mut pids, &config, 0x7df, &[0x02, 0x01, 0x0d, 0xaa])
                .unwrap()
                .is_empty()
        );
        let last_request = pids
            .iter()
            .flatten()
            .find(|pid| pid.matches(0x7df, &request))
            .unwrap()
            .last_requested
            .as_ref()
            .unwrap();
        assert!(!last_request.response_enabled);
    }

    #[test]
    fn unmatched_typed_request_uses_ron() {
        let config = Config::new().unwrap();
        let mut pids = crate::pids::entries();
        let request = [0x02, 0x09, 0x02, 0, 0, 0, 0, 0];
        let response = responses_for(&mut pids, &config, 0x7df, &request).unwrap();
        assert_eq!(response.len(), 3);
        assert_eq!(response[0].can_id, 0x7ec);
        assert_eq!(
            response[0].message,
            [0x10, 0x14, 0x49, 0x02, 0x01, 0x55, 0x35, 0x59]
        );
        assert!(pids
            .iter()
            .flatten()
            .all(|pid| pid.last_requested.is_none()));
    }

    #[test]
    fn typed_multiframe_response_preserves_the_encoded_payload() {
        let mut pids = crate::pids::entries();
        let config = Config::default();
        let expected = BmsPid {
            hv_dc_voltage: 320.0,
            hv_min_cell_voltage: 3.5,
            hv_max_cell_voltage: 3.5,
            ..BmsPid::default()
        }
        .to_bytes();
        let frames = responses_for(&mut pids, &config, 0x7e4, &[0x02, 0x21, 0x01]).unwrap();

        assert!(frames
            .iter()
            .all(|frame| frame.can_id == 0x7ec && frame.message.len() == 8));
        assert_eq!(frames[0].message[..2], [0x10, expected.len() as u8]);
        let mut payload = frames[0].message[2..].to_vec();
        for (index, frame) in frames[1..].iter().enumerate() {
            assert_eq!(frame.message[0], 0x21 + index as u8);
            payload.extend_from_slice(&frame.message[1..]);
        }
        assert_eq!(payload[..expected.len()], expected);
    }
}
