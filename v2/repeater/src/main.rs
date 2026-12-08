#![no_std]
#![no_main]

mod source;

use embassy_executor::Spawner;
use embassy_futures::join::join4;
use embassy_nrf::{
    bind_interrupts,
    config::{Debug, HfclkSource, LfclkSource},
    gpio::{Level, Output, OutputDrive},
    peripherals,
    radio::{
        self, Error,
        ieee802154::{Packet, Radio},
    },
    usb::{
        self,
        vbus_detect::{self, HardwareVbusDetect},
    },
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Instant, with_timeout};
use embassy_usb::{
    Builder, Config,
    class::cdc_acm::{CdcAcmClass, State},
};
use panic_halt as _;
use source::Source;

bind_interrupts!(struct Irqs {
    RADIO => radio::InterruptHandler<peripherals::RADIO>;
    USBD => usb::InterruptHandler<peripherals::USBD>;
    CLOCK_POWER => vbus_detect::InterruptHandler;
});

// Match the channel in ../manager/src/board/mod.rs.
const CHANNEL: u8 = 15;
const TX_RETRY_WINDOW: Duration = Duration::from_millis(10);
const USB_PACKET_SIZE: u16 = 64;
const LED_PULSE: Duration = Duration::from_millis(100);

static RX_ACTIVITY: Signal<CriticalSectionRawMutex, Source> = Signal::new();

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let mut config = embassy_nrf::config::Config::default();
    config.hfclk_source = HfclkSource::ExternalXtal;
    config.lfclk_source = LfclkSource::ExternalXtal;
    config.debug = Debug::NotConfigured;
    let peripherals = embassy_nrf::init(config);

    let mut radio = Radio::new(peripherals.RADIO, Irqs);
    radio.set_channel(CHANNEL);

    // The XIAO Plus has a common-anode RGB LED. High turns each color off.
    let green = Output::new(peripherals.P0_30, Level::High, OutputDrive::Standard);
    let blue = Output::new(peripherals.P0_06, Level::High, OutputDrive::Standard);
    let red = Output::new(peripherals.P0_26, Level::High, OutputDrive::Standard);

    let driver = usb::Driver::new(peripherals.USBD, Irqs, HardwareVbusDetect::new(Irqs));
    let mut usb_config = Config::new(0x2886, 0x8064); // XIAO nRF52840 Plus application USB ID
    usb_config.product = Some("802.15.4 Repeater");
    usb_config.max_packet_size_0 = USB_PACKET_SIZE as u8;

    let mut config_descriptor = [0; 128];
    let mut bos_descriptor = [0; 16];
    let mut control_buf = [0; USB_PACKET_SIZE as usize];
    let mut cdc_state = State::new();
    let mut builder = Builder::new(
        driver,
        usb_config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut [],
        &mut control_buf,
    );
    let cdc = CdcAcmClass::new(&mut builder, &mut cdc_state, USB_PACKET_SIZE);
    let mut usb_device = builder.build();
    let logger = embassy_usb_logger::with_class!(8192, log::LevelFilter::Info, cdc);

    log::info!("IEEE 802.15.4 repeater listening on channel {CHANNEL}");
    join4(
        repeat_frames(radio),
        usb_device.run(),
        logger,
        flash_activity(green, blue, red),
    )
    .await;
}

async fn repeat_frames(mut radio: Radio<'_>) -> ! {
    let mut packet = Packet::new();
    loop {
        if radio.receive(&mut packet).await.is_err() {
            continue;
        }

        let source = Source::from_mac_header(&packet);
        log::info!(
            "RX ch {CHANNEL} {source:?} len={} {:02x?}",
            packet.len(),
            &*packet,
        );
        RX_ACTIVITY.signal(source);

        // The driver validates and regenerates the FCS. Reuse its RX packet for TX.
        let start = Instant::now();
        let result = loop {
            match radio.try_send(&mut packet).await {
                Err(Error::ChannelInUse) if start.elapsed() < TX_RETRY_WINDOW => continue,
                result => break result,
            }
        };

        match result {
            Ok(()) => log::info!("TX ch {CHANNEL} repeated"),
            Err(error) => log::warn!("TX ch {CHANNEL} failed ({error:?})"),
        }
    }
}

async fn flash_activity(
    mut manager: Output<'_>,
    mut bridge: Output<'_>,
    mut unknown: Output<'_>,
) -> ! {
    let mut source = RX_ACTIVITY.wait().await;
    loop {
        let led = match source {
            Source::Manager => &mut manager,
            Source::ModemBridge => &mut bridge,
            Source::Unknown => &mut unknown,
        };
        led.set_low();
        let next = with_timeout(LED_PULSE, RX_ACTIVITY.wait()).await;
        led.set_high();
        source = match next {
            Ok(source) => source,
            Err(_) => RX_ACTIVITY.wait().await,
        };
    }
}
