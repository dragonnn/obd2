#![no_std]
#![no_main]

mod battery;
mod relay;
mod source;

use ::radio::{CHANNEL, TX_POWER_DBM, encode_battery_frame};
use battery::BatteryMonitor;
use embassy_executor::Spawner;
use embassy_futures::join::join5;
use embassy_nrf::{
    bind_interrupts,
    config::{Debug, HfclkSource, LfclkSource},
    gpio::{Level, Output, OutputDrive},
    pac, peripherals,
    radio::{
        self, Error,
        ieee802154::{Cca, Packet, Radio},
    },
    saadc::{self, Saadc},
    usb::{
        self,
        vbus_detect::{self, HardwareVbusDetect},
    },
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, signal::Signal};
use embassy_time::{Duration, Instant, Ticker, with_deadline, with_timeout};
use embassy_usb::{
    Builder, Config,
    class::cdc_acm::{CdcAcmClass, State},
};
use heapless::Deque;
use panic_halt as _;
use source::Source;

bind_interrupts!(struct Irqs {
    RADIO => radio::InterruptHandler<peripherals::RADIO>;
    SAADC => saadc::InterruptHandler;
    USBD => usb::InterruptHandler<peripherals::USBD>;
    CLOCK_POWER => vbus_detect::InterruptHandler;
});

const QUIET_PERIOD: Duration = Duration::from_millis(60);
const MAX_BUSY_RETRIES: u8 = 2;
const QUEUE_CAPACITY: usize = 32;
const USB_PACKET_SIZE: u16 = 64;
const LED_PULSE: Duration = Duration::from_millis(100);
const BATTERY_PERIOD: Duration = Duration::from_secs(10);

type SharedBattery<'d> = Mutex<CriticalSectionRawMutex, BatteryMonitor<'d>>;
static RX_ACTIVITY: Signal<CriticalSectionRawMutex, Source> = Signal::new();

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let mut config = embassy_nrf::config::Config::default();
    config.hfclk_source = HfclkSource::ExternalXtal;
    config.lfclk_source = LfclkSource::ExternalXtal;
    config.debug = Debug::NotConfigured;
    let peripherals = embassy_nrf::init(config);

    // Keep the XIAO Plus charger in its 100 mA setting while the repeater runs.
    let _charge_current = Output::new(peripherals.P0_13, Level::Low, OutputDrive::Standard);

    // P0.14 grounds the bottom of the divider. Open drain releases it between readings.
    let battery_enable = Output::new(
        peripherals.P0_14,
        Level::High,
        OutputDrive::Standard0Disconnect1,
    );
    let mut battery_channel = saadc::ChannelConfig::single_ended(peripherals.P0_31);
    battery_channel.gain = saadc::Gain::Gain1_3;
    battery_channel.time = saadc::Time::_40US;
    let adc = Saadc::new(
        peripherals.SAADC,
        Irqs,
        saadc::Config::default(),
        [battery_channel],
    );
    adc.calibrate().await;
    let battery = SharedBattery::new(BatteryMonitor::new(adc, battery_enable));

    let mut radio = Radio::new(peripherals.RADIO, Irqs);
    radio.set_channel(CHANNEL);
    radio.set_cca(Cca::CarrierSense);
    radio.set_transmission_power(TX_POWER_DBM);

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

    log::info!(
        "IEEE 802.15.4 repeater listening on channel {CHANNEL}, carrier sense, {} ms quiet period",
        QUIET_PERIOD.as_millis()
    );
    join5(
        repeat_frames(radio, &battery),
        usb_device.run(),
        logger,
        flash_activity(green, blue, red),
        log_battery_voltage(&battery),
    )
    .await;
}

async fn log_battery_voltage(battery: &SharedBattery<'_>) -> ! {
    let mut ticker = Ticker::every(BATTERY_PERIOD);
    loop {
        let voltage_mv = battery.lock().await.read_mv().await;
        log::info!("BAT {voltage_mv} mV");
        ticker.next().await;
    }
}

// Keep the same receive future alive if the deadline falls inside a frame.
// FRAMESTART latches when the radio has received the 802.15.4 length field.
async fn receive_until(
    radio: &mut Radio<'_>,
    packet: &mut Packet,
    deadline: Instant,
) -> Option<Result<(), Error>> {
    let started = pac::RADIO.events_framestart();
    started.write_value(0);
    let mut rx = core::pin::pin!(radio.receive(packet));
    match with_deadline(deadline, rx.as_mut()).await {
        Ok(result) => Some(result),
        Err(_) if started.read() != 0 => with_timeout(Duration::from_millis(5), rx).await.ok(),
        Err(_) => None,
    }
}

async fn repeat_frames(mut radio: Radio<'_>, battery: &SharedBattery<'_>) -> ! {
    let mut queue = Deque::<relay::Queued<Packet>, QUEUE_CAPACITY>::new();
    let mut packet = Packet::new();
    let mut idle_deadline = Instant::now() + BATTERY_PERIOD;
    let mut battery_sequence = 0u8;
    loop {
        // Listen again after every frame (including bad CRCs) and every TX attempt.
        // Battery reports only run when the forwarding queue is empty.
        let deadline = if queue.is_empty() {
            idle_deadline
        } else {
            Instant::now() + QUIET_PERIOD
        };
        match receive_until(&mut radio, &mut packet, deadline).await {
            Some(result) => {
                idle_deadline = Instant::now() + BATTERY_PERIOD;
                if result.is_err() {
                    continue;
                }
                let source = Source::from_mac_header(&packet);
                log::info!(
                    "RX ch {CHANNEL} {source:?} len={} {:02x?}",
                    packet.len(),
                    &*packet
                );
                RX_ACTIVITY.signal(source);
                let received = core::mem::replace(&mut packet, Packet::new());
                match relay::enqueue(&mut queue, received) {
                    Ok(Some(slot)) => {
                        log::info!("Forwarding bridge ACK instead of beacon for slot {slot}")
                    }
                    Ok(None) => {}
                    Err(()) => log::warn!("Relay queue full, dropped newest frame"),
                }
            }
            None => {
                let Some(next) = queue.front_mut() else {
                    send_battery_frame(&mut radio, battery, battery_sequence).await;
                    battery_sequence = battery_sequence.wrapping_add(1);
                    idle_deadline = Instant::now() + BATTERY_PERIOD;
                    continue;
                };
                // try_send performs hardware CCA. Keep the oldest packet queued
                // while listening for another quiet interval on a busy channel.
                match radio.try_send(&mut next.packet).await {
                    Err(Error::ChannelInUse) if next.busy_retries < MAX_BUSY_RETRIES => {
                        next.busy_retries += 1;
                        continue;
                    }
                    Ok(()) => log::info!("TX ch {CHANNEL} repeated"),
                    Err(error) => log::warn!("TX ch {CHANNEL} failed ({error:?})"),
                }
                queue.pop_front();
            }
        }
    }
}

async fn send_battery_frame(radio: &mut Radio<'_>, battery: &SharedBattery<'_>, sequence: u8) {
    let voltage_mv = battery.lock().await.read_mv().await;
    let mut bytes = [0; Packet::CAPACITY as usize];
    let len = encode_battery_frame(&mut bytes, sequence, voltage_mv)
        .expect("battery frame fits in a packet");
    let mut packet = Packet::new();
    packet.copy_from_slice(&bytes[..len]);
    match radio.try_send(&mut packet).await {
        Ok(()) => log::info!("TX ch {CHANNEL} battery {voltage_mv} mV"),
        Err(error) => log::warn!("TX ch {CHANNEL} battery {voltage_mv} mV failed ({error:?})"),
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
            Source::Manager | Source::Dashboard => &mut manager,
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
