//! Waveshare 2.13-inch monochrome HAT (FPC-A002, SSD1680).

use alloc::vec::Vec;
use core::cell::RefCell;
use core::convert::Infallible;

use defmt::{info, warn};
use embassy_nrf::{
    Peri,
    gpio::{Input, Level, Output, OutputDrive, Pull},
    pac::{self, gpio, shared, spim},
    peripherals::{P0_31, P1_04, P1_06},
};
use embassy_sync::blocking_mutex::CriticalSectionMutex;
use embassy_time::{Delay, Duration, Timer, block_for};
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*};
use embedded_hal::digital::{ErrorType, InputPin, OutputPin};
use embedded_hal_async::digital::Wait;
pub use epdsi::graphics::buffer::DisplayRotation;
use epdsi::{bus::EpdBusError, graphics::buffer::PageBuffer, prelude::*};
use static_cell::{ConstStaticCell, StaticCell};

use super::{SpiBus, SpiDevice};

pub const WIDTH: u32 = 122;
pub const HEIGHT: u32 = 250;
const ROW_BYTES: usize = WIDTH.div_ceil(8) as usize;
pub const FRAME_BYTES: usize = ROW_BYTES * HEIGHT as usize;

// Zero-initialized so the framebuffer lives in RAM without a flash initializer.
static FRAMEBUFFER: ConstStaticCell<[u8; FRAME_BYTES]> = ConstStaticCell::new([0; FRAME_BYTES]);
static DISPLAYED_FRAME: ConstStaticCell<[u8; FRAME_BYTES]> = ConstStaticCell::new([0; FRAME_BYTES]);

struct Waveshare213;

impl EpdPanel for Waveshare213 {
    const WIDTH: u32 = WIDTH;
    const HEIGHT: u32 = HEIGHT;
}

const DC_PIN: usize = 23; // P0.23 / J6.4, shared with the CAN controllers' SDO.
// Two 1 MHz SPI clock periods on the 64 MHz nRF52840 core.
const CAN_SDO_RELEASE_CYCLES: u32 = 128;

type DisplaySpi = SpiDevice<ChipSelect>;
type DisplayBus = SpiBusWrapper<DisplaySpi, DataCommand, Reset, Busy>;
type PanelDriver = EpdDriver<DisplayBus, Ssd1680Controller, Waveshare213>;
pub type Error = EpdBusError<
    <SpiDevice as embedded_hal::spi::ErrorType>::Error,
    Infallible,
    Infallible,
    Infallible,
>;

/// Monochrome drawing target defaulting to native panel coordinates. `On` encodes black in the framebuffer.
/// Call [`Self::flush`] to refresh the panel with black and white inverted.
pub struct Eink {
    driver: PanelDriver,
    reset: Reset,
    frame: PageBuffer<'static>,
    // Retain pixels already on the panel so byte-aligned writes preserve neighbors
    // even when the main framebuffer has pending changes outside the requested region.
    displayed: &'static mut [u8; FRAME_BYTES],
    has_base_frame: bool,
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
            miso_psel: pac::SPIM3.psel().miso().read(),
            miso_config: pac::P0.pin_cnf(DC_PIN).read(),
        };
        let reset = Reset::new(Output::new(rst, Level::Low, OutputDrive::Standard));
        let bus = SpiBusWrapper::new(SpiDevice::new(spi, cs), DataCommand, reset, busy);
        let controller = Ssd1680Controller::for_panel::<Waveshare213>();
        let mut frame = PageBuffer::new(FRAMEBUFFER.take(), WIDTH, HEIGHT, 0);
        frame.clear_byte(0xFF);
        Self {
            driver: EpdDriver::new(bus, controller),
            reset,
            frame,
            displayed: DISPLAYED_FRAME.take(),
            has_base_frame: false,
        }
    }

    /// Power up, reset, and initialize the display. Call again after power-off or deep sleep.
    pub async fn init(&mut self) -> Result<(), Error> {
        self.has_base_frame = false;
        self.driver.init(&mut Delay).await?;
        // Invert B/W RAM for display updates and retain the source-output mode.
        self.driver
            .bus_mut()
            .send_command_with_data(0x21, &[0x08, 0x80])
            .await?;
        self.driver
            .controller_mut()
            .set_refresh_mode(Ssd1680RefreshMode::Full);
        Ok(())
    }

    /// Power up and reinitialize the display after power-off or deep sleep.
    pub async fn wakeup(&mut self) -> Result<(), Error> {
        self.init().await
    }

    /// Rotate subsequent drawing into the native framebuffer.
    pub fn set_rotation(&mut self, rotation: DisplayRotation) {
        self.frame.set_rotation(rotation);
    }

    /// Send the framebuffer to the panel and wait for a full refresh.
    /// Initialize or wake the panel before calling this method.
    pub async fn flush(&mut self) -> Result<(), Error> {
        self.has_base_frame = false;
        // An interrupted partial refresh can still be asserting BUSY.
        Timer::after_millis(1).await;
        self.driver.bus_mut().wait_busy(true).await?;
        if self.driver.controller().refresh_mode() == Ssd1680RefreshMode::Partial {
            self.init().await?;
        }

        let driver = &mut self.driver;
        let frame = self.frame.as_slice();
        driver.set_window(0, 0, WIDTH - 1, HEIGHT - 1).await?;
        driver.set_cursor(0, 0).await?;
        driver.write_frame(ColorChannel::RedYellow, frame).await?;
        driver.set_cursor(0, 0).await?;
        driver
            .display_frame(ColorChannel::BlackWhite, frame, &mut Delay)
            .await?;
        self.displayed.copy_from_slice(frame);
        self.has_base_frame = true;
        Ok(())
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
        if width == 0
            || height == 0
            || x.saturating_add(width) > WIDTH
            || y.saturating_add(height) > HEIGHT
        {
            return Err(PartialUpdateError::InvalidRegion);
        }

        let x_end = x + width - 1;
        let stride = (x_end / 8 - x / 8 + 1) as usize;
        let len = stride * height as usize;
        let mut frame = Vec::new();
        frame
            .try_reserve_exact(len)
            .map_err(|_| PartialUpdateError::OutOfMemory)?;
        for row in self
            .frame
            .as_slice()
            .chunks_exact(ROW_BYTES)
            .skip(y as usize)
            .take(height as usize)
        {
            let start = (x / 8) as usize;
            frame.extend_from_slice(&row[start..start + stride]);
        }

        Ok(PartialUpdate {
            eink: self,
            x,
            y,
            size: Size::new(width, height),
            stride,
            frame,
        })
    }

    pub async fn sleep(&mut self) -> Result<(), Error> {
        self.has_base_frame = false;
        self.driver.sleep(&mut Delay).await
    }

    /// Hold RST low to shut off the HAT's power switch.
    pub fn power_off(&mut self) {
        self.has_base_frame = false;
        self.reset.set_level(Level::Low);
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
    /// Refresh the requested region. A successful [`Eink::flush`] must establish
    /// the base frame after startup, wakeup, or an interrupted refresh.
    pub async fn flush(&mut self) -> Result<(), PartialUpdateError> {
        if !self.eink.has_base_frame {
            return Err(PartialUpdateError::NeedsFullRefresh);
        }
        self.eink.has_base_frame = false;
        let x_start = self.x / 8 * 8;
        let x_end = self.x + self.size.width - 1;
        let y_end = self.y + self.size.height - 1;
        let byte_start = (x_start / 8) as usize;
        let first_mask = 0xff >> (self.x % 8);
        let last_mask = 0xff << (7 - x_end % 8);
        let last = self.stride - 1;
        let displayed_rows = self
            .eink
            .displayed
            .chunks_exact(ROW_BYTES)
            .skip(self.y as usize);
        for (frame, displayed) in self.frame.chunks_exact_mut(self.stride).zip(displayed_rows) {
            frame[0] = (frame[0] & first_mask) | (displayed[byte_start] & !first_mask);
            frame[last] = (frame[last] & last_mask) | (displayed[byte_start + last] & !last_mask);
        }

        let driver = &mut self.eink.driver;
        driver
            .controller_mut()
            .set_refresh_mode(Ssd1680RefreshMode::Partial);
        driver.set_window(x_start, self.y, x_end, y_end).await?;
        driver.set_cursor(x_start, self.y).await?;
        driver
            .display_frame(ColorChannel::BlackWhite, &self.frame, &mut Delay)
            .await?;

        // Restore the RAM window after the refresh and sync both planes for the next update.
        driver.set_window(x_start, self.y, x_end, y_end).await?;
        for channel in [ColorChannel::BlackWhite, ColorChannel::RedYellow] {
            driver.set_cursor(x_start, self.y).await?;
            driver.write_frame(channel, &self.frame).await?;
        }
        let displayed_rows = self
            .eink
            .displayed
            .chunks_exact_mut(ROW_BYTES)
            .skip(self.y as usize);
        for (frame, displayed) in self.frame.chunks_exact(self.stride).zip(displayed_rows) {
            displayed[byte_start..byte_start + self.stride].copy_from_slice(frame);
        }
        self.eink.has_base_frame = true;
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
        let mut frame =
            PageBuffer::new(&mut self.frame, self.stride as u32 * 8, self.size.height, 0);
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
        spi.enable()
            .write(|w| w.set_enable(spim::vals::Enable::Disabled));
        spi.psel()
            .miso()
            .modify(|w| w.set_connect(shared::vals::Connect::Disconnected));
        pac::P0.pin_cnf(DC_PIN).write(|w| {
            w.set_dir(gpio::vals::Dir::Output);
            w.set_input(gpio::vals::Input::Disconnect);
            w.set_drive(gpio::vals::Drive::H0h1);
        });
        spi.enable()
            .write(|w| w.set_enable(spim::vals::Enable::Enabled));
        self.pin.set_low();
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        let spi = pac::SPIM3;
        // SpiDevice also calls this on cancellation. Stop EasyDMA before
        // changing the pin assignment if the write future was dropped.
        if spi.events_end().read() == 0 {
            spi.events_stopped().write_value(0);
            spi.tasks_stop().write_value(1);
            while spi.events_stopped().read() == 0 {}
        }
        self.pin.set_high();
        spi.enable()
            .write(|w| w.set_enable(spim::vals::Enable::Disabled));
        pac::P0.pin_cnf(DC_PIN).write_value(self.miso_config);
        spi.psel().miso().write_value(self.miso_psel);
        spi.enable()
            .write(|w| w.set_enable(spim::vals::Enable::Enabled));
        Ok(())
    }
}
