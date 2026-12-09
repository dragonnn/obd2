use core::{cell::Cell, future::poll_fn, task::Poll};

use defmt::{error, unwrap, warn};
use embassy_futures::select::{Either, select, select3};
use embassy_nrf::{
    Peri, bind_interrupts,
    gpio::{Input, Output},
    pac, peripherals,
    uarte::{self, Uarte},
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Timer};

use crate::{Wdg, hfxo::Hfxo};

bind_interrupts!(struct UartIrqs {
    UARTE0 => uarte::InterruptHandler<peripherals::UARTE0>;
});

const RX_BUFFER_SIZE: usize = 1024;
const WAKE_DELAY: Duration = Duration::from_millis(2);

pub(super) static UARTE_SEND_CHANNEL: Channel<
    CriticalSectionRawMutex,
    heapless::Vec<u8, 512>,
    128,
> = Channel::new();
pub(super) static UARTE_RECEIVE_CHANNEL: Channel<
    CriticalSectionRawMutex,
    heapless::Vec<u8, RX_BUFFER_SIZE>,
    16,
> = Channel::new();

pub(super) struct ModemUart {
    pub(super) uarte: Peri<'static, peripherals::UARTE0>,
    pub(super) rxd: Peri<'static, peripherals::P0_22>,
    pub(super) txd: Peri<'static, peripherals::P0_19>,
    pub(super) timer: Peri<'static, peripherals::TIMER0>,
    pub(super) ppi_rx_idle: Peri<'static, peripherals::PPI_CH0>,
    pub(super) ppi_stop_rx: Peri<'static, peripherals::PPI_CH1>,
    pub(super) rx_wake: Input<'static>,
    pub(super) tx_wake: Output<'static>,
}

#[embassy_executor::task]
pub(super) async fn run(mut uart: ModemUart, mut watchdog: Wdg) {
    let mut config = uarte::Config::default();
    config.baudrate = uarte::Baudrate::Baud1m;
    config.parity = uarte::Parity::Included;

    let mut rx_buffer = [0; RX_BUFFER_SIZE];
    let mut received = None;
    loop {
        select(
            wait_for_receive(&mut uart.rx_wake, &rx_buffer, &mut received),
            UARTE_SEND_CHANNEL.ready_to_receive(),
        )
        .await;

        let _clock = Hfxo::start().await;
        let (mut tx, mut rx) = Uarte::new(
            uart.uarte.reborrow(),
            uart.rxd.reborrow(),
            uart.txd.reborrow(),
            UartIrqs,
            config.clone(),
        )
        .split_with_idle(
            uart.timer.reborrow(),
            uart.ppi_rx_idle.reborrow(),
            uart.ppi_stop_rx.reborrow(),
        );

        let receiving = Cell::new(false);
        let transmitting = Cell::new(false);
        let receive = async {
            loop {
                wait_for_receive(&mut uart.rx_wake, &rx_buffer, &mut received).await;
                receiving.set(true);
                let released = async {
                    uart.rx_wake.wait_for_low().await;
                    // Allow idle detection to finish after the modem lowers its wake line.
                    Timer::after_micros(100).await;
                };
                let result = select(rx.read_until_idle(&mut rx_buffer), released).await;
                rx.stop_rx().await;
                match result {
                    Either::First(Ok(size)) if size > 0 => received = Some(size),
                    Either::First(Err(err)) => error!("error reading data: {:?}", err),
                    _ => {}
                }
                receiving.set(false);
            }
        };
        let transmit = async {
            loop {
                let data = UARTE_SEND_CHANNEL.receive().await;
                transmitting.set(true);
                watchdog.pet().await;
                uart.tx_wake.set_high();
                Timer::after(WAKE_DELAY).await;
                match tx.write(&data).await {
                    Ok(()) if !data.is_empty() => stop_transmit().await,
                    Err(err) => error!("error sending data: {:?}", err),
                    _ => {}
                }
                uart.tx_wake.set_low();
                // Keep TX idle high while the modem's receiver detects the end of the frame.
                Timer::after(WAKE_DELAY).await;
                transmitting.set(false);
            }
        };

        // Poll RX and TX first so queued work can start before deciding whether to close.
        select3(
            receive,
            transmit,
            poll_fn(|_| {
                if receiving.get() || transmitting.get() {
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            }),
        )
        .await;
        // Both UART halves drop before the HFXO request is released.
    }
}

async fn wait_for_receive(wake: &mut Input<'_>, buffer: &[u8], received: &mut Option<usize>) {
    if let Some(size) = *received {
        // Keep the frame in the buffer if the session closes while the queue is full.
        poll_fn(|cx| UARTE_RECEIVE_CHANNEL.poll_ready_to_send(cx)).await;
        let data = &buffer[..size];
        warn!("received data: {=[u8]:a} with len: {}", data, size);
        unwrap!(UARTE_RECEIVE_CHANNEL.try_send(unwrap!(heapless::Vec::from_slice(data))));
        *received = None;
    }
    if wake.is_low() {
        wake.wait_for_high().await;
    }
}

async fn stop_transmit() {
    // Embassy's write completes at ENDTX. Wait for TXSTOPPED before disabling UARTE.
    pac::UARTE0.events_txstopped().write_value(0);
    pac::UARTE0.tasks_dma().tx().stop().write_value(1);
    while pac::UARTE0.events_txstopped().read() == 0 {
        Timer::after_micros(20).await;
    }
}
