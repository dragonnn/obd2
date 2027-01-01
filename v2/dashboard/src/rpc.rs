//! Dashboard postcard-rpc client for the nRF manager over UART.
//!
//! The nRF manager is the postcard-rpc server. It starts control exchanges by
//! publishing a topic; this client answers each one with a normal endpoint
//! request, so the library owns framing and sequence numbers.

use std::error::Error;
use std::io;
use std::time::Duration;

use postcard_rpc::header::{VarSeq, VarSeqKind};
use postcard_rpc::host_client::{HostClient, HostErr, IoClosed, MultiSubRxError};
use postcard_rpc::standard_icd::WireError;
use protocol::{
    HostAliveEndpoint, HostProbeTopic, Obd2PidErrorTopic, Obd2PidTopic, Obd2PidsRefreshedTopic,
    Obd2RequestTopic, Obd2ResponseTopic, RadioEventTopic, RadioRxTopic, RadioTxTopic,
    ShutdownAckEndpoint, ShutdownRequestTopic,
};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::{Instant, sleep_until, timeout};
use tracing::{debug, info, warn};
use types::{Modem, RxFrame};

use crate::can::obd2::{CustomRequest, Obd2Event};
use crate::context::{AppContext, ModemBattery};
use crate::shutdown::Action;

// U9 connects the nRF UART to Lyra UART1 (TX pin 15, RX pin 16).
const UART: &str = "/dev/ttyS1";
const BAUD: u32 = 115_200;
// The error path served by the firmware's standard ICD dispatcher.
const ERROR_PATH: &str = "error";
const OUTGOING_QUEUE: usize = 8;
const SUBSCRIPTION_QUEUE: usize = 16;
const REPLY_TIMEOUT: Duration = Duration::from_millis(500);
const RECONNECT_DELAY: Duration = Duration::from_secs(1);
const GPS_FIX_TIMEOUT: Duration = Duration::from_secs(5);
// The modem reports each reading every five seconds while the ignition is on.
const MODEM_TIMEOUT: Duration = Duration::from_secs(15);

pub async fn start(app_context: AppContext) {
    // Keep the independent reading timeouts running across UART reconnects.
    tokio::spawn(track_radio(
        app_context.radio_events.subscribe(),
        app_context.gps_active.clone(),
        app_context.modem_signal.clone(),
        app_context.modem_battery.clone(),
    ));
    loop {
        match serve(&app_context).await {
            Ok(()) => debug!("UART RPC connection closed"),
            Err(error) => warn!(port = UART, %error, "UART RPC disconnected"),
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

async fn track_radio(
    mut radio: broadcast::Receiver<RxFrame>,
    gps: watch::Sender<bool>,
    signal: watch::Sender<Option<u16>>,
    battery: watch::Sender<Option<ModemBattery>>,
) {
    let mut gps_deadline = Instant::now();
    let mut signal_deadline = gps_deadline;
    let mut battery_deadline = gps_deadline;
    loop {
        tokio::select! {
            frame = radio.recv() => match frame {
                Ok(RxFrame::Modem(Modem::GnssFix(_))) => {
                    gps_deadline = Instant::now() + GPS_FIX_TIMEOUT;
                    if !*gps.borrow() {
                        gps.send_replace(true);
                    }
                }
                Ok(RxFrame::Modem(Modem::Signal(dbm))) => {
                    signal_deadline = Instant::now() + MODEM_TIMEOUT;
                    signal.send_replace(dbm);
                }
                Ok(RxFrame::Modem(Modem::Battery { voltage, low_voltage, soc, charging })) => {
                    battery_deadline = Instant::now() + MODEM_TIMEOUT;
                    battery.send_replace(Some(ModemBattery { voltage, low_voltage, soc, charging }));
                }
                Ok(RxFrame::Modem(Modem::Disconnected)) => {
                    signal.send_replace(None);
                }
                Err(broadcast::error::RecvError::Closed) => break,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            },
            _ = sleep_until(gps_deadline), if *gps.borrow() => {
                gps.send_replace(false);
            }
            _ = sleep_until(signal_deadline), if signal.borrow().is_some() => {
                signal.send_replace(None);
            }
            _ = sleep_until(battery_deadline), if battery.borrow().is_some() => {
                battery.send_replace(None);
            }
        }
    }
}

async fn serve(app_context: &AppContext) -> Result<(), Box<dyn Error>> {
    let client = HostClient::<WireError>::try_new_serial_cobs(
        UART,
        ERROR_PATH,
        OUTGOING_QUEUE,
        BAUD,
        VarSeqKind::Seq4,
    )
    .map_err(io::Error::other)?;

    // Subscribe per connection so reconnects start with fresh readings.
    let result = tokio::select! {
        result = custom_requests(&client, app_context) => result,
        result = answer(&client, app_context) => result,
        result = publish_pids(&client, app_context) => result.map_err(Into::into),
    };

    // Stop the I/O workers that were spawned for this connection.
    client.close();
    app_context.radio_tx.send_replace(false);
    app_context.radio_rx.send_replace(false);
    result
}

// Keep answering probes and forwarding PID updates while a custom transaction
// waits for the current polling cycle to finish on the shared CAN socket.
async fn custom_requests(
    client: &HostClient<WireError>,
    app_context: &AppContext,
) -> Result<(), Box<dyn Error>> {
    let mut requests = client
        .subscribe_multi::<Obd2RequestTopic>(SUBSCRIPTION_QUEUE)
        .await?;
    let mut seq = 0;
    loop {
        let Some(frame) = recv(requests.recv().await, "OBD2 request")? else {
            continue;
        };
        let (reply, mut response) = mpsc::channel(1);
        app_context
            .obd2_pids_events
            .send(Obd2Event::Custom(CustomRequest { frame, reply }))?;
        // Allow a full driving cycle plus the request itself, even on a silent bus.
        match timeout(Duration::from_secs(10), response.recv()).await {
            Ok(Some(frame)) => {
                seq = VarSeq::wrapping_add_negative(seq);
                client
                    .publish::<Obd2ResponseTopic>(VarSeq::Seq4(seq), &frame)
                    .await?;
            }
            Ok(None) => {} // CAN task already logged the failure.
            Err(_) => warn!("Timed out waiting for the OBD2 task"),
        }
    }
}

async fn publish_pids(
    client: &HostClient<WireError>,
    app_context: &AppContext,
) -> Result<(), IoClosed> {
    let mut pid_updates = app_context.obd2_pid_updates.subscribe();
    let mut refreshed = app_context.subscribe_to_obd2_refreshes();
    let mut seq = 0;
    loop {
        // Endpoint requests use positive sequences. Reserve negative ones for telemetry.
        seq = VarSeq::wrapping_add_negative(seq);
        tokio::select! {
            // Publish queued readings before announcing their completed refresh.
            biased;
            update = pid_updates.recv() => match update {
                Ok(Ok(pid)) => client.publish::<Obd2PidTopic>(VarSeq::Seq4(seq), &pid).await?,
                Ok(Err(error)) => client.publish::<Obd2PidErrorTopic>(VarSeq::Seq4(seq), &error).await?,
                Err(broadcast::error::RecvError::Lagged(dropped)) => {
                    warn!(dropped, "Dropped stale OBD2 PID updates on UART");
                }
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            },
            result = refreshed.changed() => {
                if result.is_err() {
                    return Ok(());
                }
                client.publish::<Obd2PidsRefreshedTopic>(VarSeq::Seq4(seq), &()).await?;
            }
        }
    }
}

async fn answer(
    client: &HostClient<WireError>,
    app_context: &AppContext,
) -> Result<(), Box<dyn Error>> {
    let mut radio = client
        .subscribe_multi::<RadioEventTopic>(SUBSCRIPTION_QUEUE)
        .await?;
    let mut radio_tx = client
        .subscribe_multi::<RadioTxTopic>(SUBSCRIPTION_QUEUE)
        .await?;
    let mut radio_rx = client
        .subscribe_multi::<RadioRxTopic>(SUBSCRIPTION_QUEUE)
        .await?;
    let mut probes = client
        .subscribe_multi::<HostProbeTopic>(SUBSCRIPTION_QUEUE)
        .await?;
    let mut shutdowns = client
        .subscribe_multi::<ShutdownRequestTopic>(SUBSCRIPTION_QUEUE)
        .await?;
    info!(port = UART, baud = BAUD, "UART RPC listening");

    loop {
        tokio::select! {
            event = radio.recv() => {
                if let Some(frame) = recv(event, "radio event")? {
                    info!(?frame, "Received radio event");
                    let _ = app_context.radio_events.send(frame);
                }
            }
            tx = radio_tx.recv() => {
                if let Some(active) = recv(tx, "radio TX")? {
                    app_context.radio_tx.send_replace(active);
                }
            }
            rx = radio_rx.recv() => {
                if let Some(active) = recv(rx, "radio RX")? {
                    app_context.radio_rx.send_replace(active);
                }
            }
            probe = probes.recv() => {
                let Some(id) = recv(probe, "host probe")? else {
                    continue;
                };
                match timeout(REPLY_TIMEOUT, client.send_resp::<HostAliveEndpoint>(&id)).await {
                    Ok(Ok(())) => trace!(id, "Answered host probe"),
                    Ok(Err(HostErr::Closed)) | Err(_) => {
                        warn!(id, "Could not answer host probe");
                    }
                    Ok(Err(error)) => warn!(id, %error, "Could not answer host probe"),
                }
            }
            request = shutdowns.recv() => {
                let Some(id) = recv(request, "shutdown request")? else {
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
                // Keep answering probes while Slint closes the shutters.
                app_context.shutdown.request(Action::PowerOff);
            }
        }
    }
}

/// Extract a topic message. `None` means the subscription lagged and dropped
/// messages; the firmware retries its probe, so keep the connection open.
fn recv<T>(received: Result<T, MultiSubRxError>, what: &str) -> Result<Option<T>, Box<dyn Error>> {
    match received {
        Ok(message) => Ok(Some(message)),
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

#[tokio::test(start_paused = true)]
async fn delegated_obd2_request_round_trips_over_rpc() {
    use postcard_rpc::host_client::test_channels::new_from_channels;
    use socketcan::{CanFrame, EmbeddedFrame, Id, StandardId};
    use types::Obd2Frame;

    let (to_manager, from_dashboard) = mpsc::channel(8);
    let (to_dashboard, from_manager) = mpsc::channel(8);
    let dashboard = new_from_channels(to_manager, from_manager, VarSeqKind::Seq4);
    let manager = new_from_channels(to_dashboard, from_dashboard, VarSeqKind::Seq4);
    let mut replies = manager
        .subscribe_multi::<Obd2ResponseTopic>(8)
        .await
        .unwrap();
    let (context, mut handles) = AppContext::new();
    let exchange = async {
        let frame = Obd2Frame {
            pid: 0x7df,
            data: vec![2, 1, 13],
        };
        manager
            .publish::<Obd2RequestTopic>(VarSeq::Seq4(-1), &frame)
            .await
            .unwrap();
        let Some(Obd2Event::Custom(request)) = handles.obd2_pids_events.recv().await else {
            panic!("expected a custom CAN transaction");
        };
        let can = request.frame.request::<CanFrame>().unwrap();
        assert_eq!(can.id(), Id::Standard(StandardId::new(frame.pid).unwrap()));
        assert_eq!(can.data(), frame.data);
        let data = [3, 0x41, 13, 42, 0, 0, 0, 0];
        request
            .reply
            .send(request.frame.response(&data).unwrap())
            .await
            .unwrap();
        let response = replies.recv().await.unwrap();
        assert_eq!(response.pid, frame.pid);
        assert_eq!(response.data, data);

        let invalid = Obd2Frame {
            pid: 0x7e0,
            data: vec![0; 9],
        };
        manager
            .publish::<Obd2RequestTopic>(VarSeq::Seq4(-2), &invalid)
            .await
            .unwrap();
        let Some(Obd2Event::Custom(request)) = handles.obd2_pids_events.recv().await else {
            panic!("expected the CAN task to receive the invalid request");
        };
        assert_eq!(request.frame, invalid);
        let failure = request.frame.request::<CanFrame>().unwrap_err();
        request.reply.send(failure).await.unwrap();
        let response = replies.recv().await.unwrap();
        assert_eq!(response.pid, invalid.pid);
        assert!(response.data.is_empty());
        assert!(context.obd2_pids.is_empty());
        assert!(handles.obd2_pids_events.is_empty());
    };
    tokio::select! {
        biased;
        result = custom_requests(&dashboard, &context) => panic!("RPC stopped: {result:?}"),
        result = timeout(Duration::from_secs(2), exchange) => result.unwrap(),
    }
}

#[tokio::test(start_paused = true)]
async fn modem_readings_round_trip_and_expire_independently() {
    let (radio, events) = broadcast::channel(16);
    let (signal_tx, signal) = watch::channel(None);
    let (battery_tx, battery) = watch::channel(None);
    let tracker = tokio::spawn(track_radio(
        events,
        watch::Sender::new(false),
        signal_tx,
        battery_tx,
    ));
    let send = |reading| {
        let message = types::RxMessage::new(RxFrame::Modem(reading));
        let bytes = message.to_vec().unwrap();
        radio
            .send(types::RxMessage::from_bytes(&bytes).unwrap().frame)
            .unwrap();
    };

    send(Modem::Signal(Some(95)));
    send(Modem::Battery {
        voltage: 3.8,
        low_voltage: false,
        soc: 57,
        charging: true,
    });
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(*signal.borrow(), Some(95));
    assert_eq!(
        *battery.borrow(),
        Some(ModemBattery {
            voltage: 3.8,
            low_voltage: false,
            soc: 57,
            charging: true,
        })
    );

    send(Modem::Signal(None));
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(*signal.borrow(), None);
    assert!(battery.borrow().is_some());

    send(Modem::Signal(Some(110)));
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(*signal.borrow(), Some(110));
    assert_eq!(*battery.borrow(), None);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(*signal.borrow(), None);
    drop(radio);
    tracker.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn gps_expires_five_seconds_after_the_last_fix() {
    async fn next_state(gps: &mut watch::Receiver<bool>) -> bool {
        timeout(Duration::from_secs(6), gps.changed())
            .await
            .expect("GPS state did not change")
            .unwrap();
        *gps.borrow()
    }

    let (radio, events) = broadcast::channel(16);
    let (active, mut gps) = watch::channel(false);
    let tracker = tokio::spawn(track_radio(
        events,
        active,
        watch::Sender::new(None),
        watch::Sender::new(None),
    ));
    let fix = RxFrame::Modem(Modem::GnssFix(types::GnssFix {
        latitude: 0.0,
        longitude: 0.0,
        altitude: 0.0,
        accuracy: 1.0,
        year: 2026,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        seconds: 0,
        ms: 0,
        elapsed: 0,
    }));

    radio.send(RxFrame::Modem(Modem::Connected)).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!*gps.borrow());

    radio.send(fix.clone()).unwrap();
    assert!(next_state(&mut gps).await);

    tokio::time::sleep(Duration::from_secs(3)).await;
    let last_fix = Instant::now();
    radio.send(fix.clone()).unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(*gps.borrow());
    radio.send(RxFrame::Modem(Modem::Ping)).unwrap();
    assert!(!next_state(&mut gps).await);
    assert_eq!(last_fix.elapsed(), Duration::from_secs(5));

    radio.send(fix).unwrap();
    assert!(next_state(&mut gps).await);
    drop(radio);
    tracker.await.unwrap();
}
