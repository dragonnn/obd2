use byte::TryWrite;
use embassy_nrf::{gpio::Output, saadc::Saadc};
use embassy_time::Timer;
use ieee802154::mac::{
    Address, FooterMode, Frame, FrameContent, FrameSerDesContext, FrameType, FrameVersion, Header,
    PanId, ShortAddress,
};

const REPEATER_ADDRESS: Address = Address::Short(PanId(0x2224), ShortAddress(0x2224));
const BROADCAST_ADDRESS: Address = Address::Short(PanId(0xffff), ShortAddress::BROADCAST);
const ADC_FULL_SCALE_MV: u32 = 1800; // 0.6 V internal reference with gain 1/3.
const ADC_COUNTS: u32 = 4096;
const BATTERY_DIVIDER: u32 = 3;

pub struct BatteryMonitor<'d> {
    adc: Saadc<'d, 1>,
    enable: Output<'d>,
}

impl<'d> BatteryMonitor<'d> {
    pub fn new(adc: Saadc<'d, 1>, enable: Output<'d>) -> Self {
        Self { adc, enable }
    }

    pub async fn read_mv(&mut self) -> u16 {
        self.enable.set_low();
        Timer::after_millis(30).await;
        let mut sample = [0];
        self.adc.sample(&mut sample).await;
        self.enable.set_high();

        let raw = sample[0].max(0) as u32;
        ((raw * ADC_FULL_SCALE_MV * BATTERY_DIVIDER + ADC_COUNTS / 2) / ADC_COUNTS) as u16
    }
}

pub fn encode_battery_frame(
    bytes: &mut [u8],
    sequence: u8,
    voltage_mv: u16,
) -> byte::Result<usize> {
    Frame {
        header: Header {
            frame_type: FrameType::Data,
            frame_pending: false,
            ack_request: false,
            pan_id_compress: false,
            seq_no_suppress: false,
            ie_present: false,
            version: FrameVersion::Ieee802154_2003,
            seq: sequence,
            destination: Some(BROADCAST_ADDRESS),
            source: Some(REPEATER_ADDRESS),
            auxiliary_security_header: None,
        },
        content: FrameContent::Data,
        payload: &voltage_mv.to_le_bytes(),
        footer: [0; 2],
    }
    .try_write(
        bytes,
        &mut FrameSerDesContext::no_security(FooterMode::None),
    )
}
