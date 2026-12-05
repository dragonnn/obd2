//! Postcard-RPC server on the dedicated Dashboard UART (COBS framing, 115200 8N1).

use embassy_executor::Spawner;
use embassy_nrf::buffered_uarte::{BufferedUarte, BufferedUarteRx, BufferedUarteTx};
use embassy_sync_0_7::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::Timer;
// define_dispatch only uses the spawn function for spawned handlers.
#[allow(unused_imports)]
use postcard_rpc::server::impls::embedded_io_async_v0_7::dispatch_impl::spawn_fn;
use postcard_rpc::{
    define_dispatch,
    header::VarHeader,
    server::{
        Dispatch, Sender, Server,
        impls::embedded_io_async_v0_7::{
            WireStorage,
            dispatch_impl::{WireRxImpl, WireSpawnImpl, WireTxImpl},
        },
    },
};
use protocol::{ControlId, EchoEndpoint, EchoPayload, HostAliveEndpoint, Obd2PidTopic, ShutdownAckEndpoint};
use static_cell::ConstStaticCell;
use types::Pid;

use crate::prelude::*;

type UartTx = WireTxImpl<CriticalSectionRawMutex, BufferedUarteTx<'static>>;
type UartRx = WireRxImpl<BufferedUarteRx<'static>>;
pub type RpcSender = Sender<UartTx>;
pub type RpcServer = Server<UartTx, UartRx, &'static mut [u8], RpcDispatcher>;

const FRAME_BYTES: usize = 1024;
static WIRE: WireStorage<
    BufferedUarteRx<'static>,
    BufferedUarteTx<'static>,
    CriticalSectionRawMutex,
    FRAME_BYTES,
    FRAME_BYTES,
> = WireStorage::new();
static RX_FRAME: ConstStaticCell<[u8; FRAME_BYTES]> = ConstStaticCell::new([0; FRAME_BYTES]);

pub struct RpcContext {
    car_event_sender: CarSender,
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
        | TopicTy      | kind     | handler      |
        | -------      | ----     | -------      |
        | Obd2PidTopic | async | dashboard_obd2_pid |
    };
    topics_out: {
        list: protocol::TOPICS_OUT;
    };
}

fn echo(_context: &mut RpcContext, _header: VarHeader, payload: EchoPayload) -> EchoPayload {
    payload
}

async fn dashboard_obd2_pid(context: &mut RpcContext, _header: VarHeader, pid: Pid, _tx: &RpcSender) {
    info!("Dashboard OBD2 PID: {:?}", pid);
    if let Err(err) = context.car_event_sender.send(CarEvent::Obd2Pid(pid)).await {
        error!("error sending dashboard pid to car start: {}", defmt::Debug2Format(&err));
    }
}

async fn host_alive(_context: &mut RpcContext, _header: VarHeader, id: ControlId) {
    super::state::sender().send(super::state::DashboardEvent::EchoReply { id }).await.unwrap();
}

async fn shutdown_ack(_context: &mut RpcContext, _header: VarHeader, id: ControlId) {
    super::state::sender().send(super::state::DashboardEvent::ShutdownAck { id }).await.unwrap();
}

/// Initialize before spawning the controller so it never has to wait for UART
/// setup while handling an ignition event.
pub fn init(uart: BufferedUarte<'static>, spawner: Spawner) -> (RpcServer, RpcSender) {
    let (uart_rx, uart_tx) = uart.split();
    let (rx, tx) = WIRE.init(uart_rx, uart_tx).unwrap();
    let rpc_context = RpcContext { car_event_sender: car_event_sender() };
    let dispatcher = RpcDispatcher::new(rpc_context, spawner.into());
    let key_kind = dispatcher.min_key_len();
    let server: RpcServer = Server::new(tx, rx, RX_FRAME.take().as_mut_slice(), dispatcher, key_kind);
    let sender = server.sender();
    (server, sender)
}

#[embassy_executor::task]
pub async fn run(mut server: RpcServer) {
    info!("Dashboard UART RPC server ready");
    loop {
        let error = server.run().await;
        warn!("Dashboard UART RPC transport error: {:?}", error);
        Timer::after_millis(100).await;
    }
}
