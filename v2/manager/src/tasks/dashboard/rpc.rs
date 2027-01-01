//! Postcard-RPC server on the dedicated Dashboard UART (COBS framing, 115200 8N1).

use embassy_executor::Spawner;
use embassy_futures::{
    join::join,
    select::{Either5, select5},
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex as ChannelMutex, channel, pubsub::WaitResult};
use embassy_sync_0_7::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::Timer;
// define_dispatch only uses the spawn function for spawned handlers.
#[allow(unused_imports)]
use postcard_rpc::server::impls::embedded_io_async_v0_7::dispatch_impl::spawn_fn;
use postcard_rpc::{
    define_dispatch,
    header::{VarHeader, VarSeq},
    server::{
        Dispatch, Sender, Server, ServerError, WireRxErrorKind,
        impls::embedded_io_async_v0_7::{
            WireStorage,
            dispatch_impl::{WireRxImpl, WireSpawnImpl, WireTxImpl},
        },
    },
};
use protocol::{
    ControlId, EchoEndpoint, EchoPayload, HostAliveEndpoint, Obd2PidErrorTopic, Obd2PidTopic, Obd2PidsRefreshedTopic,
    Obd2RequestTopic, Obd2ResponseTopic, RadioEventTopic, RadioRxTopic, RadioTxTopic, ShutdownAckEndpoint,
};
use static_cell::ConstStaticCell;
use types::{Obd2Frame, Pid, PidError};

use crate::{
    board::{DashboardUart, DashboardUartRx, DashboardUartTx},
    prelude::*,
    tasks::radio::activity,
};

type UartTx = WireTxImpl<CriticalSectionRawMutex, DashboardUartTx>;
type UartRx = WireRxImpl<DashboardUartRx>;
pub type RpcSender = Sender<UartTx>;
pub type RpcServer = Server<UartTx, UartRx, &'static mut [u8], RpcDispatcher>;

const FRAME_BYTES: usize = 1024;
static WIRE: WireStorage<DashboardUartRx, DashboardUartTx, CriticalSectionRawMutex, FRAME_BYTES, FRAME_BYTES> =
    WireStorage::new();
static RX_FRAME: ConstStaticCell<[u8; FRAME_BYTES]> = ConstStaticCell::new([0; FRAME_BYTES]);

// Hold requests through dashboard boot. Leaving IgnitionOn clears unsent requests.
static OBD2_REQUESTS: channel::Channel<ChannelMutex, Obd2Frame, 8> = channel::Channel::new();
pub type DashboardObd2RequestSender = channel::Sender<'static, ChannelMutex, Obd2Frame, 8>;

pub fn dashboard_obd2_request_sender() -> DashboardObd2RequestSender {
    OBD2_REQUESTS.sender()
}

pub struct RpcContext {
    car_event_sender: CarSender,
    telemetry_update_pid_sender: TelemetryUpdatePidSender,
    obd2_refresh_sender: Obd2RefreshSender,
    obd2_response_sender: Obd2ResponseSender,
}

// The dispatcher uses these macros in const expressions. Override defmt's
// versions only in this module, including the dispatcher's generated modules.
macro_rules! assert {
    ($($args:tt)*) => { core::assert!($($args)*) };
}

macro_rules! unreachable {
    ($($args:tt)*) => { core::unreachable!($($args)*) };
}

define_dispatch! {
    app: RpcDispatcher;
    spawn_fn: spawn_fn;
    tx_impl: UartTx;
    spawn_impl: WireSpawnImpl;
    context: RpcContext;

    endpoints: {
        list: protocol::ENDPOINTS;
        | EndpointTy          | kind     | handler      |
        | ----------          | ----     | -------      |
        | EchoEndpoint        | blocking | echo         |
        | HostAliveEndpoint   | async    | host_alive   |
        | ShutdownAckEndpoint | async    | shutdown_ack |
    };
    topics_in: {
        list: protocol::TOPICS_IN;
        | TopicTy                | kind     | handler                       |
        | -------                | ----     | -------                       |
        | Obd2PidTopic           | async    | dashboard_obd2_pid            |
        | Obd2PidErrorTopic      | async    | dashboard_obd2_pid_error      |
        | Obd2PidsRefreshedTopic | blocking | dashboard_obd2_pids_refreshed |
        | Obd2ResponseTopic      | blocking | dashboard_obd2_response       |
    };
    topics_out: {
        list: protocol::TOPICS_OUT;
    };
}

fn echo(_context: &mut RpcContext, _header: VarHeader, payload: EchoPayload) -> EchoPayload {
    payload
}

async fn dashboard_obd2_pid(context: &mut RpcContext, _header: VarHeader, pid: Pid, _tx: &RpcSender) {
    context.telemetry_update_pid_sender.send(pid.clone()).await;
    if let Err(err) = context.car_event_sender.send(CarEvent::Obd2Pid(pid)).await {
        error!("error sending dashboard pid to car start: {}", defmt::Debug2Format(&err));
    }
}

async fn dashboard_obd2_pid_error(context: &mut RpcContext, _header: VarHeader, error: PidError, _tx: &RpcSender) {
    context.telemetry_update_pid_sender.send_error(error).await;
}

fn dashboard_obd2_pids_refreshed(context: &mut RpcContext, _header: VarHeader, (): (), _tx: &RpcSender) {
    context.obd2_refresh_sender.send(());
}

fn dashboard_obd2_response(context: &mut RpcContext, _header: VarHeader, response: Obd2Frame, _tx: &RpcSender) {
    context.obd2_response_sender.send(response);
}

async fn host_alive(_context: &mut RpcContext, _header: VarHeader, id: ControlId) {
    super::state::sender().send(super::state::DashboardEvent::EchoReply { id }).await.unwrap();
}

async fn shutdown_ack(_context: &mut RpcContext, _header: VarHeader, id: ControlId) {
    super::state::sender().send(super::state::DashboardEvent::ShutdownAck { id }).await.unwrap();
}

pub fn init(uart: &DashboardUart, spawner: Spawner) -> (RpcServer, RpcSender) {
    let (uart_rx, uart_tx) = uart.take_halves();
    let (rx, tx) = WIRE.init(uart_rx, uart_tx).unwrap();
    let rpc_context = RpcContext {
        car_event_sender: car_event_sender(),
        telemetry_update_pid_sender: telemetry_update_pid_sender(TelemetryPidSource::Dashboard),
        obd2_refresh_sender: obd2_refresh_sender(),
        obd2_response_sender: obd2_response_sender(),
    };
    let dispatcher = RpcDispatcher::new(rpc_context, spawner.into());
    let key_kind = dispatcher.min_key_len();
    let server: RpcServer = Server::new(tx, rx, RX_FRAME.take().as_mut_slice(), dispatcher, key_kind);
    let sender = server.sender();
    (server, sender)
}

pub(super) async fn start() {
    DashboardUart::start().await;
}

pub(super) async fn stop() {
    DashboardUart::stop().await;
}

async fn forward_radio(sender: RpcSender) {
    let mut seq = 0;
    loop {
        if !super::state::ONLINE.wait().await {
            continue;
        }
        // Subscribe only while online so a fresh session never replays old frames.
        let mut rx: RadioReceiver = radio_event_receiver();
        let mut tx_activity = activity::TX.subscribe();
        let mut rx_activity = activity::RX.subscribe();
        loop {
            let event = select5(
                super::state::ONLINE.wait(),
                OBD2_REQUESTS.receive(),
                rx.next_message(),
                tx_activity.next(),
                rx_activity.next(),
            )
            .await;
            seq = VarSeq::wrapping_add_negative(seq);
            let header = VarSeq::Seq4(seq);
            let result = match event {
                Either5::First(_) => break,
                Either5::Second(frame) => sender.publish::<Obd2RequestTopic>(header, &frame).await,
                Either5::Third(WaitResult::Lagged(count)) => {
                    warn!("Dashboard missed {} radio frames", count);
                    continue;
                }
                // Only the car state machine can delegate a CAN transaction.
                Either5::Third(WaitResult::Message(RadioEvent::Obd2Frame(_))) => continue,
                Either5::Third(WaitResult::Message(frame)) => sender.publish::<RadioEventTopic>(header, &frame).await,
                Either5::Fourth(active) => sender.publish::<RadioTxTopic>(header, &active).await,
                Either5::Fifth(active) => sender.publish::<RadioRxTopic>(header, &active).await,
            };
            if result.is_err() {
                warn!("Dashboard radio publish failed");
            }
        }
    }
}

#[embassy_executor::task]
pub async fn run(uart: DashboardUart, mut server: RpcServer) {
    uart.run(async || {
        let sender = server.sender();
        join(forward_radio(sender), async {
            loop {
                let error = server.run().await;
                if matches!(error, ServerError::RxFatal(WireRxErrorKind::ConnectionClosed)) {
                    continue;
                }
                warn!("Dashboard UART RPC transport error: {:?}", error);
                Timer::after_millis(100).await;
            }
        })
        .await;
    })
    .await;
}
