use core::{convert::Infallible, ops::Range};

use defmt::warn;
use embassy_futures::{join::join3, select::select};
use embassy_nrf::{
    Peri,
    buffered_uarte::{BufferedUarte, BufferedUarteRx, BufferedUarteTx},
    peripherals, uarte,
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, pipe::Pipe, signal::Signal};
use embedded_io_async::{ErrorType, Read, Write};
use static_cell::ConstStaticCell;

use super::{Hfxo, UartIrqs};

// Keep the I/O handles valid while the hardware driver is dropped between boots.
type UartPipe = Pipe<CriticalSectionRawMutex, 256>;
static RX_BYTES: UartPipe = Pipe::new();
static TX_BYTES: UartPipe = Pipe::new();
static START: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static STOP: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static RX_RESET: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static HALVES: ConstStaticCell<()> = ConstStaticCell::new(());

/// Resources for UARTE0, TX P0.22 / RX P1.00, connected to the Lyra via U9.
pub struct DashboardUart {
    pub(super) uarte: Peri<'static, peripherals::UARTE0>,
    pub(super) timer: Peri<'static, peripherals::TIMER0>,
    pub(super) ppi_count: Peri<'static, peripherals::PPI_CH0>,
    pub(super) ppi_restart: Peri<'static, peripherals::PPI_CH1>,
    pub(super) ppi_group: Peri<'static, peripherals::PPI_GROUP0>,
    pub(super) rxd: Peri<'static, peripherals::P1_00>,
    pub(super) txd: Peri<'static, peripherals::P0_22>,
    pub(super) config: uarte::Config,
    pub(super) rx_buffer: &'static mut [u8],
    pub(super) tx_buffer: &'static mut [u8],
}

impl DashboardUart {
    /// Take the I/O handles once, before running the UART.
    pub fn take_halves(&self) -> (DashboardUartRx, DashboardUartTx) {
        HALVES.take();
        (DashboardUartRx { chunk: [0; 64], unread: 0..0 }, DashboardUartTx(&TX_BYTES))
    }

    /// Dropping the returned driver stops DMA and releases these resources for reuse.
    pub fn open<'a>(&'a mut self, _clock: &'a Hfxo) -> BufferedUarte<'a> {
        BufferedUarte::new(
            self.uarte.reborrow(),
            self.timer.reborrow(),
            self.ppi_count.reborrow(),
            self.ppi_restart.reborrow(),
            self.ppi_group.reborrow(),
            self.rxd.reborrow(),
            self.txd.reborrow(),
            UartIrqs,
            self.config.clone(),
            self.rx_buffer,
            self.tx_buffer,
        )
    }

    // The dashboard statechart is the sole caller and waits for each transition to finish.
    pub async fn start() {
        START.signal(());
        CHANGED.wait().await;
    }

    pub async fn stop() {
        STOP.signal(());
        CHANGED.wait().await;
    }

    /// Run the supplied I/O user while the UART is active, then drop the driver.
    pub async fn run(mut self, mut connected: impl AsyncFnMut()) {
        loop {
            START.wait().await;
            let clock = Hfxo::start().await;
            let (rx, tx) = self.open(&clock).split();
            CHANGED.signal(());
            select(STOP.wait(), join3(connected(), receive(rx), transmit(tx))).await;
            // Both driver halves have dropped before releasing the clock.
            drop(clock);
            RX_BYTES.clear();
            TX_BYTES.clear();
            RX_RESET.signal(());
            CHANGED.signal(());
        }
    }
}

pub struct DashboardUartRx {
    chunk: [u8; 64],
    unread: Range<usize>,
}

impl ErrorType for DashboardUartRx {
    type Error = Infallible;
}

impl Read for DashboardUartRx {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        let next = async {
            if self.unread.is_empty() {
                self.unread = 0..RX_BYTES.read(&mut self.chunk).await;
            }
        };
        if select(RX_RESET.wait(), next).await.is_first() {
            self.unread = 0..0;
            // EOF clears postcard-rpc's partial COBS frame before the next session.
            return Ok(0);
        }

        // Stop at the delimiter so postcard-rpc cannot retain another frame across a power cycle.
        let bytes = &self.chunk[self.unread.clone()];
        let bytes = &bytes[..bytes.len().min(buf.len())];
        let count = bytes.iter().position(|byte| *byte == 0).map_or(bytes.len(), |index| index + 1);
        buf[..count].copy_from_slice(&bytes[..count]);
        self.unread.start += count;
        Ok(count)
    }
}

pub struct DashboardUartTx(&'static UartPipe);

impl ErrorType for DashboardUartTx {
    type Error = Infallible;
}

impl Write for DashboardUartTx {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        Write::write(&mut self.0, buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush().await
    }
}

async fn receive(mut rx: BufferedUarteRx<'_>) {
    loop {
        match rx.fill_buf().await {
            Ok(bytes) => {
                RX_BYTES.write_all(bytes).await;
                let count = bytes.len();
                rx.consume(count);
            }
            Err(error) => warn!("Dashboard UART receive error: {:?}", error),
        }
    }
}

async fn transmit(mut tx: BufferedUarteTx<'_>) {
    let mut buffer = [0; 64];
    loop {
        let count = TX_BYTES.read(&mut buffer).await;
        if let Err(error) = tx.write_all(&buffer[..count]).await {
            warn!("Dashboard UART transmit error: {:?}", error);
        }
    }
}
