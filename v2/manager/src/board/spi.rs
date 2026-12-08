use core::{
    convert::Infallible,
    ptr,
    sync::atomic::{Ordering, compiler_fence},
};

use embassy_embedded_hal::{
    SetConfig,
    shared_bus::{SpiDeviceError, asynch::spi::SpiDeviceWithConfig},
};
use embassy_nrf::{
    Peri,
    gpio::{Output, Pin},
    pac::{
        self, SPIM3,
        gpio::vals::{Input, Pull},
    },
    peripherals::{P0_19, P0_21, P0_23, SPI3},
    spim::{self, Spim},
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, signal::Signal};
use embassy_time::{Duration, Instant, Timer};
use embedded_hal::{
    digital::OutputPin,
    spi::{ErrorType, Operation},
};
use embedded_hal_async::spi::{SpiBus as AsyncSpiBus, SpiDevice as AsyncSpiDevice};

use super::SpiIrqs;

const IDLE_TIMEOUT: Duration = Duration::from_millis(250);
static SPI_OPENED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub struct SpiBus(Mutex<CriticalSectionRawMutex, IdleSpim>);

impl SpiBus {
    pub(super) fn new(
        peripheral: Peri<'static, SPI3>,
        sck: Peri<'static, P0_19>,
        miso: Peri<'static, P0_23>,
        mosi: Peri<'static, P0_21>,
        config: spim::Config,
    ) -> Self {
        let mut bus = IdleSpim { peripheral, sck, miso, mosi, config, driver: None, last_activity: Instant::now() };
        // The e-paper chip select saves the default SPI pin configuration during setup.
        bus.open();
        Self(Mutex::new(bus))
    }

    pub async fn run_idle(&self) -> ! {
        loop {
            let deadline = {
                let mut bus = self.0.lock().await;
                let deadline = bus.last_activity + IDLE_TIMEOUT;
                if bus.driver.is_none() {
                    None
                } else if Instant::now() >= deadline {
                    bus.close();
                    SPI_OPENED.reset();
                    None
                } else {
                    Some(deadline)
                }
            };
            if let Some(deadline) = deadline {
                Timer::at(deadline).await;
            } else {
                SPI_OPENED.wait().await;
            }
        }
    }
}

pub struct SpiDevice<CS = Output<'static>>(SpiDeviceWithConfig<'static, CriticalSectionRawMutex, IdleSpim, CS>);

impl<CS> SpiDevice<CS> {
    pub fn new(bus: &'static SpiBus, cs: CS) -> Self {
        Self(SpiDeviceWithConfig::new(&bus.0, cs, ()))
    }
}

impl<CS: OutputPin> ErrorType for SpiDevice<CS> {
    type Error = SpiDeviceError<spim::Error, CS::Error>;
}

impl<CS: OutputPin> AsyncSpiDevice for SpiDevice<CS> {
    async fn transaction(&mut self, operations: &mut [Operation<'_, u8>]) -> Result<(), Self::Error> {
        self.0.transaction(operations).await
    }
}

struct IdleSpim {
    peripheral: Peri<'static, SPI3>,
    sck: Peri<'static, P0_19>,
    miso: Peri<'static, P0_23>,
    mosi: Peri<'static, P0_21>,
    config: spim::Config,
    driver: Option<Spim<'static>>,
    last_activity: Instant,
}

impl IdleSpim {
    fn open(&mut self) {
        if self.driver.is_some() {
            return;
        }
        // SAFETY: This bus owns the peripheral and pins exclusively. It creates
        // one driver at a time and drops it before reusing the resource tokens.
        self.driver = Some(unsafe {
            Spim::new(
                self.peripheral.clone_unchecked(),
                SpiIrqs,
                self.sck.clone_unchecked(),
                self.miso.clone_unchecked(),
                self.mosi.clone_unchecked(),
                self.config.clone(),
            )
        });
        // Hold the MCP2518FD SDO lines at a defined level whenever they are undriven.
        pac::P0.pin_cnf(usize::from(self.miso.pin())).modify(|cfg| cfg.set_pull(Pull::Pulldown));
        SPI_OPENED.signal(());
    }

    fn close(&mut self) {
        let sck = pac::P0.pin_cnf(usize::from(self.sck.pin()));
        let mosi = pac::P0.pin_cnf(usize::from(self.mosi.pin()));
        let mut sck_config = sck.read();
        let mut mosi_config = mosi.read();
        drop(self.driver.take());
        apply_spim3_disable_workaround();
        // Keep the idle output levels on SCK and MOSI and bias MISO, as Spim::drop
        // disconnects all three pins. MISO's input buffer can stay off until reopen.
        sck_config.set_input(Input::Disconnect);
        mosi_config.set_input(Input::Disconnect);
        sck.write_value(sck_config);
        mosi.write_value(mosi_config);
        pac::P0.pin_cnf(usize::from(self.miso.pin())).write(|cfg| {
            cfg.set_input(Input::Disconnect);
            cfg.set_pull(Pull::Pulldown);
        });
    }

    async fn run_transfer(
        &mut self,
        operation: impl AsyncFnOnce(&mut Spim<'static>) -> Result<(), spim::Error>,
    ) -> Result<(), spim::Error> {
        let mut transfer = DmaTransfer { last_activity: &mut self.last_activity, pending: true };
        let result = operation(self.driver.as_mut().expect("SPI transaction must open the bus")).await;
        transfer.pending = false;
        result
    }
}

impl SetConfig for IdleSpim {
    type Config = ();
    type ConfigError = Infallible;

    fn set_config(&mut self, _: &()) -> Result<(), Infallible> {
        // SpiDeviceWithConfig calls this with the bus locked and before asserting CS.
        self.open();
        self.last_activity = Instant::now();
        Ok(())
    }
}

impl ErrorType for IdleSpim {
    type Error = spim::Error;
}

impl AsyncSpiBus for IdleSpim {
    async fn read(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.run_transfer(async |driver| driver.read(words).await).await
    }

    async fn write(&mut self, words: &[u8]) -> Result<(), Self::Error> {
        self.run_transfer(async |driver| driver.write(words).await).await
    }

    async fn transfer(&mut self, read: &mut [u8], write: &[u8]) -> Result<(), Self::Error> {
        self.run_transfer(async |driver| driver.transfer(read, write).await).await
    }

    async fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.run_transfer(async |driver| driver.transfer_in_place(words).await).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.last_activity = Instant::now();
        Ok(())
    }
}

struct DmaTransfer<'a> {
    last_activity: &'a mut Instant,
    pending: bool,
}

impl Drop for DmaTransfer<'_> {
    fn drop(&mut self) {
        // Embassy waits for END on completion. If a timeout dropped its transfer
        // future, stop DMA before the shared device deasserts CS and unlocks the bus.
        if self.pending && SPIM3.events_end().read() == 0 {
            SPIM3.events_stopped().write_value(0);
            SPIM3.tasks_stop().write_value(1);
            while SPIM3.events_stopped().read() == 0 {}
            compiler_fence(Ordering::SeqCst);
        }
        *self.last_activity = Instant::now();
    }
}

pub(super) fn apply_spim3_disable_workaround() {
    // Nordic MDK marks Engineering A (revision code 0) as unaffected by erratum 195.
    const REVISION_CODE: *const u32 = 0x1000_0134 as *const u32;
    const SPIM3_ERRATUM_195: *mut u32 = 0x4002_F004 as *mut u32;
    // SAFETY: These are the nRF52840 factory revision and workaround registers.
    // The caller has stopped DMA and disabled SPIM3 while holding the bus lock.
    unsafe {
        if ptr::read_volatile(REVISION_CODE) != 0 {
            ptr::write_volatile(SPIM3_ERRATUM_195, 1);
        }
    }
}
