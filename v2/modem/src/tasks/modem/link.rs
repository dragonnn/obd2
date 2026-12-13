use core::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use defmt::*;
use embassy_executor::Spawner;
use embassy_futures::select::{select, select3, Either, Either3::*};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    mutex::{Mutex, MutexGuard},
    pubsub::{DynPublisher, DynSubscriber, PubSubChannel},
    signal::Signal,
};
use embassy_time::{with_timeout, Duration, Instant, Ticker, Timer};
use nrf_modem::{
    CancellationToken, DtlsSocket, Error as NrfError, LteLink, OwnedUdpReceiveSocket, OwnedUdpSendSocket,
    PeerVerification, UdpSocket,
};
use postcard::{from_bytes, from_bytes_crc32, to_vec, to_vec_crc32};
use types::{Modem, RxFrame, RxMessage, TxFrame, TxMessage};

use crate::{
    board::Gnss,
    tasks::{reset::request_reset, uarte::current_state},
};

static TX_CHANNEL: PubSubChannel<CriticalSectionRawMutex, TxMessage, 256, 1, 16> = PubSubChannel::new();
static RX_CHANNEL: PubSubChannel<CriticalSectionRawMutex, RxMessage, 256, 2, 16> = PubSubChannel::new();
static ACK_TIMEOUT: AtomicUsize = AtomicUsize::new(0);

static CONNECTED: AtomicBool = AtomicBool::new(false);
static DISCONNECT_SIGNAL: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static FORCE_DISCONNECT_SIGNAL: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static CONNECT_LOCK: Mutex<CriticalSectionRawMutex, ()> = Mutex::new(());

#[embassy_executor::task]
pub async fn send_task(spawner: Spawner) {
    let ip: core::net::Ipv4Addr = env!("SEND_HOST").parse().unwrap();
    let port: u16 = env!("SEND_PORT").parse().unwrap();

    let mut tx_channel_sub = unwrap!(TX_CHANNEL.dyn_subscriber());
    let mut socket: Option<OwnedUdpSendSocket> = None;
    let mut timeout_ticker: Option<Ticker> = None;
    let mut starting_port: u16 = 10000;
    let mut rx_channel_sub = rx_channel_sub();
    let mut rx_channel_pub = rx_channel_pub();
    let mut txframe_shutdown = false;
    let mut link_socket_errors = 0;

    rx_channel_pub.publish_immediate(RxMessage::new(RxFrame::Modem(Modem::Boot)));

    loop {
        if starting_port < 10000 {
            starting_port = 10000;
        }

        match select3(
            tx_channel_sub.next_message_pure(),
            async {
                if txframe_shutdown {
                    txframe_shutdown = false;
                } else {
                    if let Some(timeout_ticker) = &mut timeout_ticker {
                        timeout_ticker.next().await;
                    } else {
                        futures::pending!()
                    }
                }
            },
            FORCE_DISCONNECT_SIGNAL.wait(),
        )
        .await
        {
            First(txframe) => {
                if let types::TxFrame::Modem(Modem::Reset) = txframe.frame {
                    use core::fmt::Write;
                    let mut reason = heapless::String::new();
                    core::write!(reason, "got modem reset txframe").ok();
                    crate::tasks::reset::request_reset(reason);
                }
                if let types::TxFrame::Shutdown = txframe.frame {
                    txframe_shutdown = true;
                }
                let is_modem_battery = txframe.frame.is_modem_battery();
                let txmessage = txframe;
                if socket.is_none() && !is_modem_battery {
                    {
                        info!("waiting for connect lock");
                        with_timeout(Duration::from_secs(5 * 60), CONNECT_LOCK.lock()).await.ok();
                        info!("got connect lock");
                    }
                    match with_timeout(
                        Duration::from_secs(30),
                        UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(0, 0, 0, 0), starting_port))),
                    )
                    .await
                    {
                        Ok(Ok(s)) => {
                            link_socket_errors = 0;
                            let (socket_rx, socket_tx) = s.split_owned().await.unwrap();
                            info!("connected");
                            if let Ok(task) = recv_task(socket_rx) {
                                spawner.spawn(task);
                            }
                            timeout_ticker = Some(Ticker::every(Duration::from_secs(2 * 60)));
                            socket_tx
                                .tx_frame_send(
                                    &TxMessage::new(TxFrame::Modem(Modem::Connected)),
                                    ip,
                                    port,
                                    &mut rx_channel_sub,
                                )
                                .await
                                .ok();
                            let battery = crate::tasks::battery::State::get().await;
                            socket_tx
                                .tx_frame_send(
                                    &TxMessage::new(TxFrame::Modem(battery.into())),
                                    ip,
                                    port,
                                    &mut rx_channel_sub,
                                )
                                .await
                                .ok();
                            Timer::after_millis(100).await;
                            socket = Some(socket_tx);
                            starting_port = starting_port.wrapping_add(1);
                            CONNECTED.store(true, Ordering::Relaxed);
                        }
                        Ok(Err(e)) => {
                            error!("link socket connect error {:?}", e);
                            link_socket_errors += 1;
                        }
                        Err(_) => {
                            error!("link socket connect timeout");
                            link_socket_errors += 1;
                        }
                    }
                }
                if link_socket_errors > 5 {
                    use core::fmt::Write;
                    let mut reason = heapless::String::new();
                    core::write!(reason, "link socket errors").ok();
                    request_reset(reason);
                }
                let mut drop_socket = false;
                if let Some(current_socket) = &mut socket {
                    if !txmessage.frame.is_modem() {
                        timeout_ticker.as_mut().map(|t| t.reset());
                    }
                    match current_socket.tx_frame_send(&txmessage, ip, port, &mut rx_channel_sub).await {
                        Ok(_) => {}
                        Err(e) => {
                            error!("link socket send error {:?}", e);
                            drop_socket = true;
                        }
                    }
                }
                if drop_socket {
                    if let Some(socket) = socket.take() {
                        let state = current_state().await;
                        socket.tx_frame_send(&TxFrame::State(state).into(), ip, port, &mut rx_channel_sub).await.ok();
                        match with_timeout(Duration::from_secs(5), socket.deactivate()).await {
                            Ok(_) => {
                                info!("socket closed");
                            }
                            Err(e) => {
                                error!("link socket close error {:?}", e);
                            }
                        }
                        CONNECTED.store(false, Ordering::Relaxed);
                        DISCONNECT_SIGNAL.signal(());
                        timeout_ticker = None;
                        crate::tasks::uarte::reset();
                    }
                }
            }
            Second(_) => {
                error!("tx_channel_sub timeout");
                if let Some(socket) = &mut socket {
                    let state = current_state().await;
                    socket.tx_frame_send(&TxFrame::State(state).into(), ip, port, &mut rx_channel_sub).await.ok();
                    if let Some(gnss) = crate::tasks::gnss::State::get_current_fix().await {
                        socket
                            .tx_frame_send(
                                &TxMessage::new(TxFrame::Modem(Modem::GnssFix(gnss))),
                                ip,
                                port,
                                &mut rx_channel_sub,
                            )
                            .await
                            .ok();
                    }
                    socket
                        .tx_frame_send(
                            &TxMessage::new(TxFrame::Modem(Modem::Disconnected)),
                            ip,
                            port,
                            &mut rx_channel_sub,
                        )
                        .await
                        .ok();
                    crate::tasks::uarte::reset();
                }
                if let Some(socket) = socket.take() {
                    embassy_time::Timer::after(Duration::from_secs(1)).await;
                    match with_timeout(Duration::from_secs(5), socket.deactivate()).await {
                        Ok(_) => {
                            info!("socket closed");
                        }
                        Err(e) => {
                            error!("link socket close error {:?}", e);
                        }
                    }
                    CONNECTED.store(false, Ordering::Relaxed);
                    DISCONNECT_SIGNAL.signal(());
                    timeout_ticker = None;
                    crate::tasks::uarte::reset();
                }
            }
            Third(_) => {
                error!("force disconnect");
                if let Some(socket) = socket.take() {
                    let state = current_state().await;
                    socket.tx_frame_send(&TxFrame::State(state).into(), ip, port, &mut rx_channel_sub).await.ok();
                    match with_timeout(Duration::from_secs(5), socket.deactivate()).await {
                        Ok(_) => {
                            info!("socket closed");
                        }
                        Err(e) => {
                            error!("link socket close error {:?}", e);
                        }
                    }
                    CONNECTED.store(false, Ordering::Relaxed);
                    DISCONNECT_SIGNAL.signal(());
                    timeout_ticker = None;
                    crate::tasks::uarte::reset();
                }
            }
        }
    }
}

#[embassy_executor::task]
pub async fn recv_task(socket_rx: OwnedUdpReceiveSocket) {
    warn!("recv task start");
    let mut rx_buf = [0; 512];
    let rx_pub = unwrap!(RX_CHANNEL.dyn_publisher());
    loop {
        match select(DISCONNECT_SIGNAL.wait(), socket_rx.receive_from(&mut rx_buf)).await {
            Either::First(_) => break,
            Either::Second(Ok((readed, _peer))) => match types::RxMessage::from_bytes_encrypted(&readed) {
                Ok(rx_message) => {
                    rx_pub.publish_immediate(rx_message);
                }
                Err(_err) => {
                    error!("error decoding rx message");
                }
            },
            Either::Second(Err(err)) => {
                error!("got socket_rx error: {:?}", err);
                break;
            }
        }
    }
    with_timeout(Duration::from_secs(5), socket_rx.deactivate()).await.ok();
    warn!("recv task exit");
}

trait TxMessageSend {
    async fn tx_frame_send(
        &self,
        message: &TxMessage,
        ip: core::net::Ipv4Addr,
        port: u16,
        rx: &mut RxChannelSub,
    ) -> Result<(), NrfError>;
}

impl TxMessageSend for OwnedUdpSendSocket {
    async fn tx_frame_send(
        &self,
        message: &TxMessage,
        ip: core::net::Ipv4Addr,
        port: u16,
        rx: &mut RxChannelSub,
    ) -> Result<(), nrf_modem::Error> {
        //info!("sending message {:?}", message);
        if ACK_TIMEOUT.load(Ordering::Relaxed) > 20 {
            use core::fmt::Write;
            let mut reason = heapless::String::new();
            core::write!(reason, "link ack over 20").ok();
            crate::tasks::reset::request_reset(reason);
        }

        if message.needs_ack() {
            // Drain only the UDP subscriber. clear() also drops ACKs waiting for UART.
            while rx.try_next_message_pure().is_some() {}
        }
        let ack_wait = Instant::now();
        loop {
            match with_timeout(
                Duration::from_secs(15),
                self.send_to(
                    &message.to_vec_encrypted().map_err(|_| nrf_modem::Error::Utf8Error)?,
                    (ip.octets(), port).into(),
                ),
            )
            .await
            {
                Ok(Ok(_)) => {
                    if message.needs_ack() {
                        loop {
                            match with_timeout(Duration::from_secs(15), rx.next_message_pure()).await {
                                Ok(rx_frame) => {
                                    if let types::RxFrame::TxFrameAck(ack_id) = rx_frame.frame {
                                        if ack_id == message.id {
                                            ACK_TIMEOUT.store(0, Ordering::Relaxed);
                                            return Ok(());
                                        }
                                    }
                                }
                                Err(_) => {
                                    ACK_TIMEOUT.fetch_add(1, Ordering::Relaxed);
                                    error!("ack timeout");
                                }
                            }
                            if ack_wait.elapsed() > Duration::from_secs(60) {
                                error!("ack timeout inside loop");
                                return Err(nrf_modem::Error::Utf8Error);
                            }
                        }
                    } else {
                        return Ok(());
                    }
                }
                Ok(Err(e)) => {
                    error!("send error {:?}", e);
                    return Err(nrf_modem::Error::Utf8Error);
                }
                Err(_) => {
                    error!("send timeout");
                    return Err(nrf_modem::Error::Utf8Error);
                }
            }
        }
    }
}

pub type TxChannelPub = DynPublisher<'static, TxMessage>;
pub type RxChannelSub = DynSubscriber<'static, RxMessage>;
pub type RxChannelPub = DynPublisher<'static, RxMessage>;

pub fn tx_channel_pub() -> TxChannelPub {
    unwrap!(TX_CHANNEL.dyn_publisher())
}

pub fn send_message(msg: &str) {
    tx_channel_pub().publish_immediate(
        TxFrame::Modem(Modem::Message(alloc::string::String::from(msg))).into(),
    );
}

pub fn rx_channel_sub() -> RxChannelSub {
    unwrap!(RX_CHANNEL.dyn_subscriber())
}

pub fn rx_channel_pub() -> RxChannelPub {
    unwrap!(RX_CHANNEL.dyn_publisher())
}

pub fn connected() -> bool {
    CONNECTED.load(Ordering::Relaxed)
}

pub async fn force_disconnect_and_lock() -> Option<MutexGuard<'static, CriticalSectionRawMutex, ()>> {
    let lock = with_timeout(Duration::from_secs(5 * 60), CONNECT_LOCK.lock()).await.ok();
    if connected() {
        FORCE_DISCONNECT_SIGNAL.signal(());
    }
    lock
}
