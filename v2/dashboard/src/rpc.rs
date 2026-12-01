//! Lyra-side postcard-rpc client for the nRF manager over UART.
//!
//! The nRF manager is the postcard-rpc server. It starts control exchanges by
//! publishing a topic; this client answers each one with a normal endpoint
//! request, so the library owns framing and sequence numbers.

use std::error::Error;
use std::io;
use std::thread;
use std::time::Duration;

use lyra_protocol::{HostAliveEndpoint, HostProbeTopic, ShutdownAckEndpoint, ShutdownRequestTopic};
use postcard_rpc::header::VarSeqKind;
use postcard_rpc::host_client::{HostClient, HostErr, MultiSubRxError};
use postcard_rpc::standard_icd::WireError;
use tokio::runtime::Builder;
use tokio::time::timeout;
use tracing::{debug, error, info, warn};

mod logging;

// U9 connects the nRF UART to Lyra UART1 (TX pin 15, RX pin 16).
const UART: &str = "/dev/ttyS1";
const BAUD: u32 = 115_200;
// The error path served by the firmware's standard ICD dispatcher.
const ERROR_PATH: &str = "error";
const OUTGOING_QUEUE: usize = 8;
const SUBSCRIPTION_QUEUE: usize = 16;
const REPLY_TIMEOUT: Duration = Duration::from_millis(500);
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

pub fn start() -> io::Result<()> {
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    thread::Builder::new()
        .name("lyra-rpc".into())
        .spawn(move || {
            tracing::subscriber::with_default(logging::subscriber(), || runtime.block_on(run()));
        })?;
    Ok(())
}

async fn run() {
    let mut shutdown_started = false;
    loop {
        match serve(&mut shutdown_started).await {
            Ok(()) => debug!("UART RPC connection closed"),
            Err(error) => warn!(port = UART, %error, "UART RPC disconnected"),
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

async fn serve(shutdown_started: &mut bool) -> Result<(), Box<dyn Error>> {
    let client = HostClient::<WireError>::try_new_serial_cobs(
        UART,
        ERROR_PATH,
        OUTGOING_QUEUE,
        BAUD,
        VarSeqKind::Seq4,
    )
    .map_err(io::Error::other)?;

    let result = answer(&client, shutdown_started).await;

    // Stop the I/O workers that were spawned for this connection.
    client.close();
    result
}

async fn answer(
    client: &HostClient<WireError>,
    shutdown_started: &mut bool,
) -> Result<(), Box<dyn Error>> {
    let mut probes = client
        .subscribe_multi::<HostProbeTopic>(SUBSCRIPTION_QUEUE)
        .await?;
    let mut shutdowns = client
        .subscribe_multi::<ShutdownRequestTopic>(SUBSCRIPTION_QUEUE)
        .await?;
    info!(port = UART, baud = BAUD, "UART RPC listening");

    loop {
        tokio::select! {
            probe = probes.recv() => {
                let Some(id) = recv(&probe, "host probe")? else {
                    continue;
                };
                match timeout(REPLY_TIMEOUT, client.send_resp::<HostAliveEndpoint>(&id)).await {
                    Ok(Ok(())) => debug!(id, "Answered host probe"),
                    Ok(Err(HostErr::Closed)) | Err(_) => {
                        warn!(id, "Could not answer host probe");
                    }
                    Ok(Err(error)) => warn!(id, %error, "Could not answer host probe"),
                }
            }
            request = shutdowns.recv() => {
                let Some(id) = recv(&request, "shutdown request")? else {
                    continue;
                };
                match timeout(REPLY_TIMEOUT, client.send_resp::<ShutdownAckEndpoint>(&id)).await {
                    Ok(Ok(())) => info!(id, "Acknowledged shutdown request"),
                    Ok(Err(error)) => {
                        warn!(id, %error, "Could not acknowledge shutdown request; not powering off");
                        continue;
                    }
                    Err(_) => {
                        warn!(id, "Could not acknowledge shutdown request; not powering off");
                        continue;
                    }
                }
                // The firmware has the acknowledgement, so the reply left this
                // port and poweroff may stop us at any moment.
                poweroff(shutdown_started);
            }
        }
    }
}

/// Extract a topic message. `None` means the subscription lagged and dropped
/// messages; the firmware retries its probe, so keep the connection open.
fn recv<T: Copy>(
    received: &Result<T, MultiSubRxError>,
    what: &str,
) -> Result<Option<T>, Box<dyn Error>> {
    match received {
        Ok(message) => Ok(Some(*message)),
        Err(MultiSubRxError::IoClosed) => Err(io::Error::new(
            io::ErrorKind::NotConnected,
            format!("{what} subscription closed"),
        )
        .into()),
        Err(MultiSubRxError::Lagged(dropped)) => {
            warn!(what, dropped, "Dropped stale UART RPC messages");
            Ok(None)
        }
    }
}

fn poweroff(shutdown_started: &mut bool) {
    if *shutdown_started {
        debug!("Poweroff already requested");
        return;
    }
    match tokio::process::Command::new("/sbin/poweroff").spawn() {
        Ok(mut child) => {
            *shutdown_started = true;
            info!("Poweroff started");
            // BusyBox syncs storage before notifying init. Keep answering probes.
            tokio::spawn(async move {
                match child.wait().await {
                    Ok(status) if status.success() => {}
                    Ok(status) => error!(%status, "Poweroff failed"),
                    Err(error) => error!(%error, "Could not wait for poweroff"),
                }
            });
        }
        Err(error) => error!(%error, "Could not start poweroff"),
    }
}
