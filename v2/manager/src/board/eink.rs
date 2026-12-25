//! Waveshare 2.13-inch monochrome HAT (FPC-A002, SSD1680).

use alloc::vec::Vec;
use core::{cell::RefCell, convert::Infallible};

use defmt::{info, trace};
use embassy_nrf::{
    Peri,
    gpio::{Input, Level, Output, OutputDrive, Pull},
    pac::{self, gpio, shared, spim},
    peripherals::{P0_31, P1_04, P1_06},
};
use embassy_sync::blocking_mutex::CriticalSectionMutex;
use embassy_time::{Delay, Duration, Instant, Timer};
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*, primitives::Rectangle};
use embedded_hal::digital::{ErrorType, InputPin, OutputPin};
use embedded_hal_async::digital::Wait;
pub use epdsi::graphics::buffer::DisplayRotation;
use epdsi::{bus::EpdBusError, controllers::ssd168x::cmd, graphics::buffer::PageBuffer, prelude::*};
use static_cell::{ConstStaticCell, StaticCell};

use super::{SpiBus, SpiDevice, spi::apply_spim3_disable_workaround};

mod window;

pub const WIDTH: u32 = 122;
pub const HEIGHT: u32 = 250;
const ROW_BYTES: usize = WIDTH.div_ceil(8) as usize;
pub const FRAME_BYTES: usize = ROW_BYTES * HEIGHT as usize;
const MAX_PARTIAL_REFRESHES: u8 = 20;
const MAX_FULL_REFRESH_AGE: Duration = Duration::from_secs(24 * 60 * 60);
pub const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);

// Zero-initialized so the framebuffer lives in RAM without a flash initializer.
static FRAMEBUFFER: ConstStaticCell<[u8; FRAME_BYTES]> = ConstStaticCell::new([0; FRAME_BYTES]);
static DISPLAYED_FRAME: ConstStaticCell<[u8; FRAME_BYTES]> = ConstStaticCell::new([0; FRAME_BYTES]);

struct Waveshare213;

impl EpdPanel for Waveshare213 {
    const WIDTH: u32 = WIDTH;
    const HEIGHT: u32 = HEIGHT;
}

const DC_PIN: usize = 23; // P0.23 / J6.4, shared with the CAN controllers' SDO.
// Two CAN SPI clock periods at 1 MHz on the 64 MHz nRF52840 core.
const CAN_SDO_RELEASE_CYCLES: u32 = 128;

type DisplaySpi = SpiDevice<ChipSelect>;
type DisplayBus = SpiBusWrapper<DisplaySpi, DataCommand, Reset, Busy>;
type PanelDriver = EpdDriver<DisplayBus, Ssd1680Controller, Waveshare213>;
pub type Error = EpdBusError<<SpiDevice as embedded_hal::spi::ErrorType>::Error, Infallible, Infallible, Infallible>;

#[derive(Clone, Copy, PartialEq, defmt::Format)]
enum BaseFrame {
    Missing,
    // The first partial after a full waveform needs a reset and RAM restore.
    AfterFull,
    Ready,
}

/// Monochrome drawing target defaulting to native panel coordinates.
/// `On` draws black and `Off` draws white. Call [`Self::flush`] to refresh the panel.
pub struct Eink {
    driver: PanelDriver,
    reset: Reset,
    frame: PageBuffer<'static>,
    // The last confirmed image on the panel survives a HAT power cycle in nRF RAM.
    displayed: &'static mut [u8; FRAME_BYTES],
    last_full_refresh: Option<Instant>,
    partial_refreshes: u8,
    base: BaseFrame,
}

impl Eink {
    pub(super) fn new(
        spi: &'static SpiBus,
        cs: Peri<'static, P0_31>,
        irq: Peri<'static, P1_04>,
        rst: Peri<'static, P1_06>,
    ) -> Self {
        let busy = Busy(Input::new(irq, Pull::None));
        let cs = ChipSelect {
            pin: Output::new(cs, Level::High, OutputDrive::HighDrive),
            bus_frequency: pac::SPIM3.frequency().read(),
            miso_psel: pac::SPIM3.psel().miso().read(),
            miso_config: pac::P0.pin_cnf(DC_PIN).read(),
        };
        let reset = Reset::new(Output::new(rst, Level::Low, OutputDrive::Standard));
        let bus = SpiBusWrapper::new(SpiDevice::new(spi, cs), DataCommand, reset, busy);
        // RST also switches panel power on this HAT. Preserve the RAM and settings
        // loaded between initialization and the partial refresh trigger.
        let controller = Ssd1680Controller::for_panel::<Waveshare213>().with_partial_reset(false);
        let mut frame = PageBuffer::new(FRAMEBUFFER.take(), WIDTH, HEIGHT, 0);
        frame.clear_byte(0xFF);
        Self {
            driver: EpdDriver::new(bus, controller),
            reset,
            frame,
            displayed: DISPLAYED_FRAME.take(),
            last_full_refresh: None,
            partial_refreshes: 0,
            base: BaseFrame::Missing,
        }
    }

    /// Power up, reset, and initialize the display. Call again after power-off or deep sleep.
    pub async fn init(&mut self) -> Result<(), Error> {
        self.base = BaseFrame::Missing;
        Self::stop_analog_drive(&mut self.driver).await?;
        Self::init_driver(&mut self.driver).await
    }

    async fn init_driver(driver: &mut PanelDriver) -> Result<(), Error> {
        trace!("eink controller init, pulsing RST");
        driver.init(&mut Delay).await?;
        driver.controller_mut().set_refresh_mode(Ssd1680RefreshMode::Full);
        trace!("eink controller initialized, BUSY high={:?}", driver.bus_mut().busy_is_high());
        Ok(())
    }

    /// Reinitialize after power-off or deep sleep and restore the known image to controller RAM.
    pub async fn wakeup(&mut self) -> Result<(), Error> {
        trace!("eink wakeup, cached image={}", self.last_full_refresh.is_some());
        self.init().await?;
        if self.last_full_refresh.is_some() {
            Self::write_full_frame_pair(&mut self.driver, self.displayed).await?;
            self.base = BaseFrame::Ready;
            trace!("eink cached image restored to both RAM planes");
        }
        Ok(())
    }

    /// Return the timestamp to retain for a partial refresh. A cancelled refresh
    /// leaves the cached image invalid so the next flush establishes a full frame.
    async fn begin_refresh(&mut self, force_full: bool) -> Result<Option<Instant>, Error> {
        let partial = !force_full
            && self.base != BaseFrame::Missing
            && self.partial_refreshes < MAX_PARTIAL_REFRESHES
            && self.last_full_refresh.is_some_and(|last| last.elapsed() < MAX_FULL_REFRESH_AGE);
        if partial && self.base == BaseFrame::AfterFull {
            self.wakeup().await?;
        }
        self.base = BaseFrame::Missing;
        Ok(self.last_full_refresh.take().filter(|_| partial))
    }

    fn finish_refresh(&mut self, previous_full_refresh: Option<Instant>) {
        if let Some(last) = previous_full_refresh {
            self.last_full_refresh = Some(last);
            self.partial_refreshes += 1;
            self.base = BaseFrame::Ready;
        } else {
            self.last_full_refresh = Some(Instant::now());
            self.partial_refreshes = 0;
            self.base = BaseFrame::AfterFull;
        }
    }

    async fn write_full_frame_pair(driver: &mut PanelDriver, frame: &[u8]) -> Result<(), Error> {
        driver.set_window(0, 0, WIDTH - 1, HEIGHT - 1).await?;
        Self::write_frame_pair(driver, 0, 0, frame).await
    }

    async fn write_frame_pair(driver: &mut PanelDriver, x: u32, y: u32, frame: &[u8]) -> Result<(), Error> {
        for channel in [ColorChannel::RedYellow, ColorChannel::BlackWhite] {
            driver.set_cursor(x, y).await?;
            driver.write_frame(channel, frame).await?;
        }
        Ok(())
    }

    async fn refresh_full(driver: &mut PanelDriver, frame: &[u8]) -> Result<(), Error> {
        // An interrupted refresh can still be asserting BUSY.
        Timer::after_millis(1).await;
        info!("eink full refresh waiting for idle, BUSY high={:?}", driver.bus_mut().busy_is_high());
        driver.bus_mut().wait_busy(true).await?;
        if driver.controller().refresh_mode() == Ssd1680RefreshMode::Partial {
            Self::stop_analog_drive(driver).await?;
            Self::init_driver(driver).await?;
        }
        Self::write_full_frame_pair(driver, frame).await?;
        info!("eink full refresh trigger, wrote {} bytes per plane", frame.len());
        let started = Instant::now();
        driver.refresh(&mut Delay).await?;
        info!(
            "eink full refresh finished in {} ms, BUSY high={:?}",
            started.elapsed().as_millis(),
            driver.bus_mut().busy_is_high(),
        );
        Ok(())
    }

    async fn refresh_partial(
        driver: &mut PanelDriver,
        x: u32,
        y: u32,
        x_end: u32,
        y_end: u32,
        frame: &[u8],
    ) -> Result<(), Error> {
        driver.controller_mut().set_refresh_mode(Ssd1680RefreshMode::Partial);
        driver.set_window(x, y, x_end, y_end).await?;
        driver.set_cursor(x, y).await?;
        trace!("eink partial refresh start, {} bytes, BUSY high={:?}", frame.len(), driver.bus_mut().busy_is_high());
        let started = Instant::now();
        // On this HAT, cycling analog power with 0xFF progressively fades black.
        // Keep the analog supply and clock on until the end of the partial series.
        driver.write_frame(ColorChannel::BlackWhite, frame).await?;
        let bus = driver.bus_mut();
        bus.send_command_with_data(cmd::BORDER_WAVEFORM_CONTROL, &[0x80]).await?;
        bus.send_command_with_data(cmd::UPDATE_DISPLAY_CTRL2, &[0xFC]).await?;
        bus.send_command(cmd::MASTER_ACTIVATE).await?;
        bus.wait_busy_assert(&mut Delay, true, 500).await?;
        bus.wait_busy(true).await?;
        info!(
            "eink partial refresh finished in {} ms, BUSY high={:?}, syncing RAM planes",
            started.elapsed().as_millis(),
            driver.bus_mut().busy_is_high(),
        );
        // Sync both planes for further partial updates while the HAT stays on.
        Self::write_frame_pair(driver, x, y, frame).await
    }

    /// Rotate subsequent drawing into the native framebuffer.
    pub fn set_rotation(&mut self, rotation: DisplayRotation) {
        self.frame.set_rotation(rotation);
    }

    /// Refresh the drawn frame. A known base frame enables partial refresh
    /// until the count or age limit calls for a full refresh.
    /// Initialize or wake the panel before flushing.
    pub async fn flush_full(&mut self) -> Result<(), Error> {
        self.flush_inner(true).await
    }

    pub async fn flush(&mut self) -> Result<(), Error> {
        self.flush_inner(false).await
    }

    async fn flush_inner(&mut self, full: bool) -> Result<(), Error> {
        info!(
            "eink flush base_frame={} partials={}/{} last_full_age_s={:?}",
            self.base,
            self.partial_refreshes,
            MAX_PARTIAL_REFRESHES,
            self.last_full_refresh.map(|last| last.elapsed().as_secs()),
        );
        let previous_full_refresh = self.begin_refresh(full).await?;
        let frame = self.frame.as_slice();
        if previous_full_refresh.is_some() {
            Self::refresh_partial(&mut self.driver, 0, 0, WIDTH - 1, HEIGHT - 1, frame).await?;
        } else {
            Self::refresh_full(&mut self.driver, frame).await?;
        }
        self.displayed.copy_from_slice(frame);
        self.finish_refresh(previous_full_refresh);
        Ok(())
    }

    /// Flush a widget's framebuffer edits in the current drawing orientation.
    /// Restore the previous image after power-off, or rebuild it after a failed transfer.
    pub async fn flush_region(&mut self, area: Rectangle) -> Result<(), PartialUpdateError> {
        let area = area.intersection(&self.bounding_box());
        if area.is_zero_sized() {
            return Ok(());
        }
        let (x, y, width, height) = window::native(area, self.frame.rotation());
        let result = embassy_time::with_timeout(REFRESH_TIMEOUT, async {
            if self.base == BaseFrame::Missing {
                self.wakeup().await?;
                if self.base == BaseFrame::Missing {
                    return Ok(self.flush_full().await?);
                }
            }
            self.prepare_partial_update(x, y, width, height)?.flush().await
        })
        .await
        .unwrap_or(Err(PartialUpdateError::Panel(EpdBusError::Timeout)));

        if result.is_err() {
            // The framebuffer contains all widget edits, including this failed update.
            self.base = BaseFrame::Missing;
            self.last_full_refresh = None;
        }
        result
    }

    /// Create a drawing target for an in-bounds, non-empty rectangle in native panel coordinates.
    /// The target starts with the current framebuffer contents and uses coordinates
    /// relative to `(x, y)`. Drawing immediately updates the main framebuffer.
    pub fn prepare_partial_update(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<PartialUpdate<'_>, PartialUpdateError> {
        if width == 0 || height == 0 || x.saturating_add(width) > WIDTH || y.saturating_add(height) > HEIGHT {
            return Err(PartialUpdateError::InvalidRegion);
        }

        let x_end = x + width - 1;
        let stride = (x_end / 8 - x / 8 + 1) as usize;
        let len = stride * height as usize;
        let mut frame = Vec::new();
        frame.try_reserve_exact(len).map_err(|_| PartialUpdateError::OutOfMemory)?;
        for row in self.frame.as_slice().chunks_exact(ROW_BYTES).skip(y as usize).take(height as usize) {
            let start = (x / 8) as usize;
            frame.extend_from_slice(&row[start..start + stride]);
        }

        Ok(PartialUpdate { eink: self, x, y, size: Size::new(width, height), stride, frame })
    }

    pub async fn sleep(&mut self) -> Result<(), Error> {
        self.base = BaseFrame::Missing;
        Self::stop_analog_drive(&mut self.driver).await?;
        self.driver.sleep(&mut Delay).await
    }

    async fn stop_analog_drive(driver: &mut PanelDriver) -> Result<(), Error> {
        if driver.controller().refresh_mode() != Ssd1680RefreshMode::Partial {
            return Ok(());
        }
        let bus = driver.bus_mut();
        bus.wait_busy(true).await?;
        bus.send_command_with_data(cmd::UPDATE_DISPLAY_CTRL2, &[0x83]).await?;
        bus.send_command(cmd::MASTER_ACTIVATE).await?;
        Timer::after_millis(1).await;
        bus.wait_busy(true).await?;
        driver.controller_mut().set_refresh_mode(Ssd1680RefreshMode::Full);
        trace!("eink analog shutdown complete (0x83)");
        Ok(())
    }

    /// Stop the partial drive before cutting HAT power. Always lower RST,
    /// even if the controller stops responding.
    pub async fn power_off(&mut self) -> Result<(), Error> {
        self.base = BaseFrame::Missing;
        let result =
            embassy_time::with_timeout(Duration::from_secs(2), Self::stop_analog_drive(&mut self.driver)).await;
        self.reset.set_level(Level::Low);
        self.driver.controller_mut().set_refresh_mode(Ssd1680RefreshMode::Full);
        result.unwrap_or(Err(EpdBusError::Timeout))
    }
}

impl OriginDimensions for Eink {
    fn size(&self) -> Size {
        match self.frame.rotation() {
            DisplayRotation::Rotate0 | DisplayRotation::Rotate180 => Size::new(WIDTH, HEIGHT),
            DisplayRotation::Rotate90 | DisplayRotation::Rotate270 => Size::new(HEIGHT, WIDTH),
        }
    }
}

impl DrawTarget for Eink {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let bounds = self.bounding_box();
        self.frame.draw_iter(pixels.into_iter().filter(|Pixel(point, _)| bounds.contains(*point)))
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.frame.clear_byte(match color {
            BinaryColor::On => 0x00,
            BinaryColor::Off => 0xFF,
        });
        Ok(())
    }
}

#[derive(Debug, defmt::Format)]
pub enum PartialUpdateError {
    InvalidRegion,
    OutOfMemory,
    NeedsFullRefresh,
    Panel(Error),
}

impl From<Error> for PartialUpdateError {
    fn from(error: Error) -> Self {
        Self::Panel(error)
    }
}

/// Heap-backed drawing target borrowing the display until dropped.
/// `(0, 0)` is the top-left of the requested rectangle.
pub struct PartialUpdate<'a> {
    eink: &'a mut Eink,
    x: u32,
    y: u32,
    size: Size,
    stride: usize,
    frame: Vec<u8>,
}

impl PartialUpdate<'_> {
    /// Apply the requested region to a known base frame. A full waveform is used
    /// when the count or age limit expires, preserving pixels outside the region.
    pub async fn flush(&mut self) -> Result<(), PartialUpdateError> {
        if self.eink.base == BaseFrame::Missing {
            return Err(PartialUpdateError::NeedsFullRefresh);
        }
        let previous_full_refresh = self.eink.begin_refresh(false).await?;
        let x_start = self.x / 8 * 8;
        let x_end = self.x + self.size.width - 1;
        let y_end = self.y + self.size.height - 1;
        let byte_start = (x_start / 8) as usize;
        let first_mask = 0xff >> (self.x % 8);
        let last_mask = 0xff << (7 - x_end % 8);
        let last = self.stride - 1;
        let displayed_rows = self.eink.displayed.chunks_exact(ROW_BYTES).skip(self.y as usize);
        for (frame, displayed) in self.frame.chunks_exact_mut(self.stride).zip(displayed_rows) {
            frame[0] = (frame[0] & first_mask) | (displayed[byte_start] & !first_mask);
            frame[last] = (frame[last] & last_mask) | (displayed[byte_start + last] & !last_mask);
        }

        if previous_full_refresh.is_some() {
            Eink::refresh_partial(&mut self.eink.driver, x_start, self.y, x_end, y_end, &self.frame).await?;
        }

        // The displayed image plus this region is the full-refresh fallback.
        // The drawing buffer can contain edits outside this region.
        let displayed_rows = self.eink.displayed.chunks_exact_mut(ROW_BYTES).skip(self.y as usize);
        for (frame, displayed) in self.frame.chunks_exact(self.stride).zip(displayed_rows) {
            displayed[byte_start..byte_start + self.stride].copy_from_slice(frame);
        }
        if previous_full_refresh.is_none() {
            Eink::refresh_full(&mut self.eink.driver, self.eink.displayed).await?;
        }
        self.eink.finish_refresh(previous_full_refresh);
        Ok(())
    }
}

impl OriginDimensions for PartialUpdate<'_> {
    fn size(&self) -> Size {
        self.size
    }
}

impl DrawTarget for PartialUpdate<'_> {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let mut frame = PageBuffer::new(&mut self.frame, self.stride as u32 * 8, self.size.height, 0);
        let mut full_frame = PageBuffer::new(self.eink.frame.as_mut_slice(), WIDTH, HEIGHT, 0);
        for Pixel(point, color) in pixels {
            let (x, y) = (point.x as u32, point.y as u32);
            if x < self.size.width && y < self.size.height {
                let black = color == BinaryColor::On;
                frame.set_pixel(x + self.x % 8, y, black);
                full_frame.set_pixel(self.x + x, self.y + y, black);
            }
        }
        Ok(())
    }
}

type ResetOutput = CriticalSectionMutex<RefCell<Output<'static>>>;

#[derive(Clone, Copy)]
struct Reset(&'static ResetOutput);

impl Reset {
    fn new(output: Output<'static>) -> Self {
        static OUTPUT: StaticCell<ResetOutput> = StaticCell::new();
        Self(OUTPUT.init(CriticalSectionMutex::new(RefCell::new(output))))
    }

    fn set_level(&self, level: Level) {
        self.0.lock(|output| output.borrow_mut().set_level(level));
    }
}

impl ErrorType for Reset {
    type Error = Infallible;
}

impl OutputPin for Reset {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        self.set_level(Level::Low);
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        self.set_level(Level::High);
        Ok(())
    }
}

// epdsi sets DC before taking the SPI mutex. These writes only preload the
// GPIO output latch. P0.23 stays an input until the e-ink CS hook owns the bus.
struct DataCommand;

impl ErrorType for DataCommand {
    type Error = Infallible;
}

impl OutputPin for DataCommand {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        pac::P0.outclr().write(|w| w.set_pin(DC_PIN, true));
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        pac::P0.outset().write(|w| w.set_pin(DC_PIN, true));
        Ok(())
    }
}

struct Busy(Input<'static>);

impl ErrorType for Busy {
    type Error = Infallible;
}

impl InputPin for Busy {
    fn is_high(&mut self) -> Result<bool, Self::Error> {
        let high = self.0.is_high();
        Ok(high)
    }

    fn is_low(&mut self) -> Result<bool, Self::Error> {
        let low = self.0.is_low();
        Ok(low)
    }
}

impl Wait for Busy {
    async fn wait_for_high(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_high().await;
        Ok(())
    }

    async fn wait_for_low(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_low().await;
        Ok(())
    }

    async fn wait_for_rising_edge(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_rising_edge().await;
        Ok(())
    }

    async fn wait_for_falling_edge(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_falling_edge().await;
        Ok(())
    }

    async fn wait_for_any_edge(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_any_edge().await;
        Ok(())
    }
}

struct ChipSelect {
    pin: Output<'static>,
    bus_frequency: spim::regs::Frequency,
    miso_psel: shared::regs::Psel,
    miso_config: gpio::regs::PinCnf,
}

impl ErrorType for ChipSelect {
    type Error = Infallible;
}

impl OutputPin for ChipSelect {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        // SpiDevice holds the bus mutex here, so both CAN chip selects are high.
        cortex_m::asm::delay(CAN_SDO_RELEASE_CYCLES);
        let spi = pac::SPIM3;
        spi.enable().write(|w| w.set_enable(spim::vals::Enable::Disabled));
        apply_spim3_disable_workaround();
        self.bus_frequency = spi.frequency().read();
        spi.frequency().write(|w| w.set_frequency(spim::vals::Frequency::M4));
        spi.psel().miso().modify(|w| w.set_connect(shared::vals::Connect::Disconnected));
        pac::P0.pin_cnf(DC_PIN).write(|w| {
            w.set_dir(gpio::vals::Dir::Output);
            w.set_input(gpio::vals::Input::Disconnect);
            w.set_drive(gpio::vals::Drive::H0h1);
        });
        spi.enable().write(|w| w.set_enable(spim::vals::Enable::Enabled));
        self.pin.set_low();
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        let spi = pac::SPIM3;
        // The shared driver stops EasyDMA on cancellation before releasing CS.
        self.pin.set_high();
        spi.enable().write(|w| w.set_enable(spim::vals::Enable::Disabled));
        apply_spim3_disable_workaround();
        spi.frequency().write_value(self.bus_frequency);
        pac::P0.pin_cnf(DC_PIN).write_value(self.miso_config);
        spi.psel().miso().write_value(self.miso_psel);
        spi.enable().write(|w| w.set_enable(spim::vals::Enable::Enabled));
        Ok(())
    }
}
