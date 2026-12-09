#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

extern crate alloc;

mod hfxo;
mod modem_uart;

use byte::TryRead;
use byte::TryWrite;
use defmt::*;
use embassy_executor::Spawner;
use embassy_futures::select::{Either::*, select};
use embassy_nrf::{
    Peri, bind_interrupts,
    gpio::{Input, Level, Output, OutputDrive, Pull},
    peripherals, radio,
    wdt::{Config, Watchdog, WatchdogHandle},
};
use embassy_time::Duration;
use embassy_time::Timer;
use embedded_alloc::LlffHeap as Heap;
use hfxo::Hfxo;
use ieee802154::mac::FooterMode;
use ieee802154::mac::FrameSerDesContext;
use modem_uart::{ModemUart, UARTE_RECEIVE_CHANNEL, UARTE_SEND_CHANNEL};
use {defmt_rtt as _, panic_probe as _};

#[global_allocator]
static HEAP: Heap = Heap::empty();

bind_interrupts!(struct Ieee802154Irqs {
    RADIO => radio::InterruptHandler<peripherals::RADIO>;
});
pub struct Wdg(WatchdogHandle);

impl Wdg {
    pub async fn new(wdt: Peri<'static, peripherals::WDT>) -> (Self, Self) {
        let mut config = Config::default();
        config.timeout_ticks = 32768 * 120;

        #[cfg(not(debug_assertions))]
        {
            config.action_during_debug_halt = embassy_nrf::wdt::HaltConfig::Pause;
        }

        let (_wdt, [handle, handle2]) = match Watchdog::try_new(wdt, config) {
            Ok(x) => x,
            Err(_) => {
                defmt::error!(
                    "watchdog already active with wrong config, waiting for it to timeout..."
                );
                loop {
                    Timer::after(Duration::from_millis(100)).await;
                }
            }
        };

        (Self(handle), Self(handle2))
    }

    pub async fn pet(&mut self) {
        self.0.pet();
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut config = embassy_nrf::config::Config::default();
    config.hfclk_source = embassy_nrf::config::HfclkSource::Internal;
    config.lfclk_source = embassy_nrf::config::LfclkSource::ExternalXtal;
    // Thingy:91 ties VDD and VDDH to 1.8 V, so it uses REG1 in Normal Voltage mode.
    config.dcdc.reg1 = true;

    let p = embassy_nrf::init(config);
    // The continuously listening radio needs the crystal for the lifetime of the bridge.
    let _radio_clock = Hfxo::start().await;
    let (mut wdg0, wdg1) = Wdg::new(p.WDT).await;

    let mut ieee802154 = embassy_nrf::radio::ieee802154::Radio::new(p.RADIO, Ieee802154Irqs);
    ieee802154.set_channel(15);
    ieee802154.set_cca(radio::ieee802154::Cca::CarrierSense);
    info!("Radio initialized");
    let modem_uart = ModemUart {
        uarte: p.UARTE0,
        rxd: p.P0_22, // MCU_IF6
        txd: p.P0_19, // MCU_IF7
        timer: p.TIMER0,
        ppi_rx_idle: p.PPI_CH0,
        ppi_stop_rx: p.PPI_CH1,
        rx_wake: Input::new(p.P0_25, Pull::Down), // MCU_IF5
        tx_wake: Output::new(p.P1_00, Level::Low, OutputDrive::Standard), // MCU_IF4
    };
    let ctx = ieee802154::mac::frame::FrameSerDesContext::no_security(FooterMode::None);

    let mut uarte_rx_packet: heapless::Vec<u8, 512> = heapless::Vec::new();
    let uarte_send_channel_pub = UARTE_SEND_CHANNEL.sender();

    let mut current_chunk_count = 0;
    let mut current_chunk = 0;

    let mut rx_packet_seq = 0x00u8;
    let mut tx_packet_seq = 0x00u8;

    spawner.spawn(unwrap!(modem_uart::run(modem_uart, wdg1)));

    loop {
        let mut rx_packet = radio::ieee802154::Packet::new();
        match select(
            ieee802154.receive(&mut rx_packet),
            UARTE_RECEIVE_CHANNEL.receive(),
        )
        .await
        {
            First(ieee802154_result) => {
                if ieee802154_result.is_ok() {
                    match ieee802154::mac::Frame::try_read(&rx_packet, FooterMode::None) {
                        Ok((frame, _size)) => {
                            if !frame_seq_number_check(frame.header.seq, &mut tx_packet_seq) {
                                warn!("frame with same seq number received");
                                continue;
                            }
                            match frame.header.destination {
                                Some(ieee802154::mac::Address::Short(chunk_count, chunk)) => {
                                    let chunk_count = chunk_count.0 as u8;
                                    let chunk = chunk.0 as u8;
                                    if frame.header.frame_pending {
                                        warn!("found first frame!");
                                        current_chunk_count = chunk_count;
                                        current_chunk = chunk;
                                    } else {
                                        info!(
                                            "frame: {:?} with seq_number: {}",
                                            frame.header, frame.header.seq
                                        );
                                    }

                                    if current_chunk_count == chunk_count
                                        && (current_chunk == chunk || current_chunk + 1 == chunk)
                                    {
                                        if let Err(err) =
                                            uarte_rx_packet.extend_from_slice(&frame.payload)
                                        {
                                            error!("Error extending uarte_rx_packet: {:?}", err);
                                            uarte_rx_packet.clear();
                                            current_chunk_count = 0;
                                        } else {
                                            current_chunk = chunk;
                                            if current_chunk_count == chunk + 1 {
                                                info!(
                                                    "Got all chunks, sending to uarte_send_channel_pub"
                                                );
                                                uarte_send_channel_pub
                                                    .send(uarte_rx_packet.clone())
                                                    .await;
                                                uarte_rx_packet.clear();
                                                current_chunk_count = 0;
                                            }
                                        }
                                    } else {
                                        error!(
                                            "Invalid chunk count or chunk, current: {} {} got: {} {}",
                                            current_chunk_count, current_chunk, chunk_count, chunk
                                        );
                                        uarte_rx_packet.clear();
                                        current_chunk_count = 0;
                                    }
                                }
                                _ => {
                                    error!("Invalid destination");
                                }
                            }
                        }
                        Err(err) => {
                            error!("Error reading frame: {:?}", defmt::Debug2Format(&err));
                        }
                    }
                } else {
                    error!("Receive failed");
                }
            }
            Second(uarte_result) => {
                if let Err(err) = ieee802154
                    .try_send_buffer(&uarte_result, &mut rx_packet_seq)
                    .await
                {
                    error!("Error sending packet: {:?}", err);
                }
                info!("uarte packet sent");
            }
        }

        wdg0.pet().await;
    }
}

pub trait TryIeee802154Send {
    async fn try_send_buffer(
        &mut self,
        packet: &[u8],
        seq_number: &mut u8,
    ) -> Result<(), embassy_nrf::radio::Error>;

    async fn try_send_raw(
        &mut self,
        packet: &mut radio::ieee802154::Packet,
    ) -> Result<(), embassy_nrf::radio::Error>;
}

impl TryIeee802154Send for embassy_nrf::radio::ieee802154::Radio<'_> {
    async fn try_send_raw(
        &mut self,
        tx_packet: &mut radio::ieee802154::Packet,
    ) -> Result<(), embassy_nrf::radio::Error> {
        self.try_send(tx_packet).await?;
        Ok(())
    }
    async fn try_send_buffer(
        &mut self,
        packet: &[u8],
        seq_number: &mut u8,
    ) -> Result<(), embassy_nrf::radio::Error> {
        let chunks = packet.chunks(100);
        let chunks_count = chunks.len();
        warn!("Chunks count: {}", chunks_count);
        for (c, chunk) in chunks.enumerate() {
            let frame = ieee802154::mac::Frame {
                header: ieee802154::mac::Header {
                    frame_type: ieee802154::mac::FrameType::Data,
                    frame_pending: false,
                    ack_request: false,
                    pan_id_compress: false,
                    seq_no_suppress: false,
                    ie_present: false,
                    version: ieee802154::mac::FrameVersion::Ieee802154_2003,
                    seq: *seq_number,
                    destination: Some(ieee802154::mac::Address::Short(
                        ieee802154::mac::PanId(chunks_count as u16),
                        ieee802154::mac::ShortAddress(c as u16),
                    )),
                    source: Some(ieee802154::mac::Address::Short(
                        ieee802154::mac::PanId(0x2223),
                        ieee802154::mac::ShortAddress(0x2223),
                    )),
                    auxiliary_security_header: None,
                },
                payload: chunk,
                footer: [0, 0],
                content: ieee802154::mac::FrameContent::Data,
            };
            let mut radio_tx_packet = radio::ieee802154::Packet::new();
            let mut tx_packet = [0; 256];
            match frame.try_write(
                &mut tx_packet,
                &mut FrameSerDesContext::no_security(FooterMode::Explicit),
            ) {
                Ok(res) => {
                    radio_tx_packet.copy_from_slice(&tx_packet[0..res]);
                    info!("radio_tx_packet.len(): {}", radio_tx_packet.len());
                    self.try_send_raw(&mut radio_tx_packet).await?;
                }
                Err(err) => {
                    error!("error writing frame: {:?}", defmt::Debug2Format(&err));
                }
            }
            *seq_number = seq_number.wrapping_add(1);
        }
        Ok(())
    }
}

fn frame_seq_number_check(new_rx_seq_number: u8, current_rx_seq_number: &mut u8) -> bool {
    if new_rx_seq_number == *current_rx_seq_number {
        warn!("frame with same seq number received");
        false
    } else if new_rx_seq_number == current_rx_seq_number.wrapping_add(1) {
        *current_rx_seq_number = new_rx_seq_number;
        true
    } else if new_rx_seq_number == 0 && *current_rx_seq_number == 0 {
        warn!("frame seq number both 0");
        true
    } else {
        warn!(
            "frame seq number out of order, expected: {}, got: {}",
            current_rx_seq_number, new_rx_seq_number
        );
        *current_rx_seq_number = new_rx_seq_number;
        true
    }
}
