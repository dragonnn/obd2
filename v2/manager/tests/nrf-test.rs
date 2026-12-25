#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

use {cortex_m as _, cortex_m_rt as _, defmt_rtt as _, embassy_nrf as _};

use manager::board;

#[path = "../src/tasks/eink/widgets/mod.rs"]
mod widgets;

#[embedded_test::tests]
mod tests {
    use embassy_nrf::{
        Peri,
        gpio::{Level, Output, OutputDrive, Pin},
        peripherals::{P0_31, P1_06},
    };
    use embassy_time::{Duration, Instant, Ticker, Timer, with_timeout};
    use embedded_can::{Frame as _, StandardId};
    use embedded_graphics::{
        mono_font::MonoTextStyle,
        pixelcolor::BinaryColor,
        prelude::*,
        primitives::{PrimitiveStyle, Rectangle},
        text::{Alignment, Baseline, Text, TextStyleBuilder},
    };
    use manager::board::{self, Can, Hfxo, eink::PartialUpdate};
    use mcp251xfd::{Error, Frame, ReceivedFrame};
    use profont::PROFONT_12_POINT;

    #[test]
    fn hello_world() {
        defmt::info!("hello world");
    }

    #[test]
    async fn board() {
        let _board = board::setup();
        defmt::info!("hello world");
    }

    #[test]
    async fn die_temperature_shares_crystal() {
        let mut sensor = board::setup().temperature;
        let crystal_requested = || embassy_nrf::pac::CLOCK.hfclkrun().read().status();
        for shared in [false, true] {
            let radio_clock = if shared { Some(Hfxo::start().await) } else { None };
            let celsius = defmt::unwrap!(with_timeout(Duration::from_millis(10), sensor.read_celsius()).await);
            defmt::info!("nRF52840 die temperature {} C", celsius);
            defmt::assert!((-40.0..=85.0).contains(&celsius));
            defmt::assert!(crystal_requested() == shared);
            drop(radio_clock);
            defmt::assert!(!crystal_requested());
        }
    }

    #[test]
    async fn spi_reopens_after_idle() {
        use embassy_futures::select::select;
        use embassy_nrf::pac::{P0, SPIM3, gpio::vals::Pull, spim::vals::Enable};

        let board = board::setup();
        let mut can = board.can_listen;
        let enabled = || SPIM3.enable().read().enable();
        select(board.spi.run_idle(), async {
            for _ in 0..2 {
                Timer::after_millis(350).await;
                defmt::assert!(enabled() == Enable::Disabled);
                defmt::assert!(P0.pin_cnf(23).read().pull() == Pull::Pulldown);
                defmt::unwrap!(can.init().await, "CAN SPI access after idle failed");
                defmt::assert!(enabled() == Enable::Enabled);
                defmt::assert!(P0.pin_cnf(23).read().pull() == Pull::Pulldown);
                defmt::unwrap!(can.sleep().await, "CAN sleep after SPI reopen failed");
            }
        })
        .await;
    }

    #[test]
    async fn dashboard_uart_reopens_after_drop() {
        use embassy_nrf::pac::{CLOCK, UARTE0, uarte::vals::Enable};

        let mut uart = board::setup().dashboard_uart;
        let enabled = || UARTE0.enable().read().enable();
        let crystal_requested = || CLOCK.hfclkrun().read().status();
        defmt::assert!(enabled() == Enable::Disabled);
        defmt::assert!(!crystal_requested());
        for _ in 0..2 {
            let clock = Hfxo::start().await;
            let driver = uart.open(&clock);
            defmt::assert!(enabled() == Enable::Enabled);
            defmt::assert!(crystal_requested());
            // Closing the UART during a radio slot must leave the crystal running.
            let radio_clock = Hfxo::start().await;
            drop(driver);
            drop(clock);
            defmt::assert!(enabled() == Enable::Disabled);
            defmt::assert!(crystal_requested());
            drop(radio_clock);
            defmt::assert!(!crystal_requested());
        }
    }

    #[test]
    #[timeout(60)]
    async fn eink_hello_world() {
        let mut board = board::setup();
        let display = &mut board.eink;
        let message = [
            "##### #   #  #### #   # # # #",
            "#     #   # #     #  #  # # #",
            "#     #   # #     # #   # # #",
            "####  #   # #     ##    # # #",
            "#     #   # #     # #   # # #",
            "#     #   # #     #  #",
            "#      ###   #### #   # # # #",
        ];
        let scale = 3;
        let size = display.size();
        let left = (size.height as i32 - message[0].len() as i32 * scale) / 2;
        let top = (size.width as i32 - message.len() as i32 * scale) / 2;
        let square = Size::new_equal(scale as u32);
        let ink = PrimitiveStyle::with_fill(BinaryColor::On);
        display.clear(BinaryColor::Off).unwrap();
        for (row, pixels) in message.iter().enumerate() {
            for (column, pixel) in pixels.bytes().enumerate() {
                if pixel == b'#' {
                    let x = left + column as i32 * scale;
                    let y = top + row as i32 * scale;
                    // Rotate the landscape message into native panel coordinates.
                    Rectangle::new(Point::new(size.width as i32 - y - scale, x), square)
                        .into_styled(ink)
                        .draw(display)
                        .unwrap();
                }
            }
        }

        defmt::info!("Initializing e-ink panel");
        defmt::unwrap!(display.init().await, "E-ink init failed");
        defmt::info!("Refreshing e-ink panel");
        let refresh_started = Instant::now();
        defmt::unwrap!(display.flush().await, "E-ink refresh failed");
        let refresh_ms = refresh_started.elapsed().as_millis();
        // A full refresh takes seconds. A quick SPI write alone can succeed with BUSY stuck low.
        defmt::assert!(
            refresh_ms >= 100,
            "E-ink refresh ended in {} ms",
            refresh_ms
        );
        defmt::unwrap!(display.sleep().await, "E-ink sleep failed");
        defmt::info!("Check the e-ink panel for FUCK!!!");
    }

    #[test]
    #[timeout(60)]
    async fn eink_black_power_cycle() {
        run_black_cycles(false).await;
    }

    #[test]
    #[timeout(60)]
    async fn eink_toggle_power_cycle() {
        run_black_cycles(true).await;
    }

    async fn run_black_cycles(toggle_patch: bool) {
        let mut board = board::setup();
        let display = &mut board.eink;
        // Match the first rotated status row in native panel coordinates.
        let size = display.size();
        let width = profont::PROFONT_9_POINT.character_size.height.next_multiple_of(8);
        let x = size.width / 8 * 8 - width;
        let margin = 6;

        display.clear(BinaryColor::On).unwrap();
        defmt::unwrap!(display.init().await);
        defmt::unwrap!(display.flush_full().await);
        defmt::unwrap!(display.power_off().await);
        defmt::info!("Black reference established. Watch for fading inside and outside the first row.");

        // The sixth update would trigger the driver's automatic full refresh.
        for cycle in 1..=5 {
            Timer::after_secs(5).await;
            defmt::info!("Black background {}/5 waking panel", cycle);
            defmt::unwrap!(display.wakeup().await);
            let mut row = defmt::unwrap!(display.prepare_partial_update(x, margin, width, size.height - 2 * margin));
            if toggle_patch {
                let white = cycle % 2 == 1;
                let patch = Rectangle::with_center(row.bounding_box().center(), Size::new(12, 32));
                row.fill_solid(&patch, if white { BinaryColor::Off } else { BinaryColor::On }).unwrap();
                defmt::info!("Center patch white={}", white);
            }
            defmt::unwrap!(row.flush().await);
            defmt::unwrap!(display.power_off().await);
            defmt::info!("Black background {}/5 complete, panel off", cycle);
        }
    }

    #[test]
    #[timeout(60)]
    async fn eink_text_power_cycle() {
        run_text_updates(true).await;
    }

    #[test]
    #[timeout(60)]
    async fn eink_text_once_fc() {
        run_text_updates(false).await;
    }

    async fn run_text_updates(power_cycle: bool) {
        use manager::board::eink::DisplayRotation;
        use profont::PROFONT_9_POINT;

        use crate::widgets::{Text, Widget};

        let mut board = board::setup();
        let display = &mut board.eink;
        display.set_rotation(DisplayRotation::Rotate90);
        display.clear(BinaryColor::On).unwrap();
        defmt::unwrap!(display.init().await);
        defmt::unwrap!(display.flush_full().await);
        let mut row = Text::<64>::new(display.size().width as i32 - 7, 6)
            .with_font(&PROFONT_9_POINT)
            .with_alignment(Alignment::Right);
        let labels = ["Car: AwaitIgnition", "Car: On", "Car: CheckCharging", "Car: Charging", "Car: Off"];

        for label in labels {
            if power_cycle {
                defmt::unwrap!(display.power_off().await);
            }
            Timer::after_secs(5).await;
            defmt::info!("E-ink text update '{}'", label);
            row.set_text(label).unwrap();
            assert!(defmt::unwrap!(row.draw(display).await));
            assert!(!defmt::unwrap!(row.draw(display).await));
        }
        defmt::unwrap!(display.power_off().await);
    }

    #[test]
    #[timeout(60)]
    async fn eink_parked_power_cycle() {
        use manager::board::eink::DisplayRotation;

        use crate::widgets::{Panel, Text, Widget};

        let mut display = board::setup().eink;
        display.set_rotation(DisplayRotation::Rotate90);
        display.clear(BinaryColor::On).unwrap();
        defmt::unwrap!(display.init().await);
        defmt::unwrap!(display.flush_full().await);
        let mut panel = Panel::new(0, 0);
        panel.set_charge(None, None);
        assert!(defmt::unwrap!(panel.draw(&mut display).await));
        let pid = types::Icu2Pid { front_door_driver_side_open: true, ..Default::default() };
        panel.set_car(Some(&pid));
        assert!(defmt::unwrap!(panel.draw(&mut display).await));

        // Cross the five-partial limit without redrawing the car. Only the footer should change.
        let mut footer = Text::<24>::new(6, 103);
        defmt::info!("Check that the lower front door remains open through all seven power cycles");
        for cycle in 1..=7 {
            defmt::unwrap!(display.power_off().await);
            Timer::after_secs(2).await;
            footer.set_text(&heapless::format!(24; "Power cycle {cycle}/7").unwrap()).unwrap();
            assert!(defmt::unwrap!(footer.draw(&mut display).await));
        }
        defmt::unwrap!(display.power_off().await);
    }

    #[test]
    #[timeout(60)]
    async fn eink_refresh_budget() {
        let mut display = board::setup().eink;
        display.clear(BinaryColor::On).unwrap();
        defmt::unwrap!(display.init().await);
        defmt::unwrap!(display.flush_full().await);
        defmt::unwrap!(display.flush().await);
        // Force a full refresh while partials are still allowed. This must
        // restart the budget for both full-frame and region flushes.
        defmt::unwrap!(display.flush_full().await);
        for index in 1..=7 {
            let start = Instant::now();
            let mut row = defmt::unwrap!(display.prepare_partial_update(0, 0, 16, 16));
            defmt::unwrap!(row.flush().await);
            let elapsed = start.elapsed().as_millis();
            defmt::assert!((elapsed > 1500) == (index == 6), "update {} took {} ms", index, elapsed);
        }
        defmt::unwrap!(display.power_off().await);
    }

    #[test]
    #[timeout(60)]
    async fn eink_partial_update() {
        let total = 7;
        let mut board = board::setup();
        let display = &mut board.eink;
        let width = 112;
        let height = PROFONT_12_POINT.character_size.height * 2 + 2;
        let x = (display.size().width - width) / 2;
        let y = (display.size().height - height) / 2;

        defmt::unwrap!(display.init().await, "E-ink init failed");
        let marker = Rectangle::new(Point::new(4, 4), Size::new(8, 8));
        marker.into_styled(PrimitiveStyle::with_fill(BinaryColor::On)).draw(display).unwrap();
        {
            let mut update = defmt::unwrap!(display.prepare_partial_update(x, y, width, height));
            draw_counter(&mut update, 0, total);
        }
        defmt::unwrap!(display.flush().await, "E-ink full refresh failed");

        let mut ticker = Ticker::every(Duration::from_secs(5));
        for current in 1..=total {
            defmt::unwrap!(display.power_off().await);
            ticker.next().await;
            defmt::unwrap!(display.wakeup().await, "E-ink wakeup failed");

            if current > 1 {
                // Leave an edit pending outside the region to check the full-refresh fallback.
                marker.into_styled(PrimitiveStyle::with_fill(BinaryColor::Off)).draw(display).unwrap();
            }
            let mut update = defmt::unwrap!(display.prepare_partial_update(x, y, width, height));
            draw_counter(&mut update, current, total);
            let started = Instant::now();
            if current == 1 {
                // Exercise the same full-frame drawing path as the car status task.
                defmt::unwrap!(display.flush().await, "E-ink frame refresh failed");
            } else {
                defmt::unwrap!(update.flush().await, "E-ink region refresh failed");
            }
            defmt::info!("E-ink update {} took {} ms", current, started.elapsed().as_millis());
        }
        defmt::unwrap!(display.power_off().await);
    }

    fn draw_counter(update: &mut PartialUpdate<'_>, current: u32, total: u32) {
        let message = heapless::format!(36; "Partial update\n{current}/{total}").unwrap();
        let font = MonoTextStyle::new(&PROFONT_12_POINT, BinaryColor::On);
        let style = TextStyleBuilder::new()
            .alignment(Alignment::Center)
            .baseline(Baseline::Top)
            .build();
        let top_center = Point::new(update.size().width as i32 / 2, 1);

        update.clear(BinaryColor::Off).unwrap();
        Text::with_text_style(&message, top_center, font, style)
            .draw(update)
            .unwrap();
    }

    #[test]
    #[ignore]
    #[timeout(30)]
    async fn eink_dc_high() {
        let p = embassy_nrf::init(Default::default());
        let _can_listen_cs = Output::new(p.P0_18, Level::High, OutputDrive::HighDrive);
        let _can_obd2_cs = Output::new(p.P0_07, Level::High, OutputDrive::HighDrive);
        cortex_m::asm::delay(128);
        hold_eink_pin_high(p.P0_23, p.P0_31, p.P1_06, "DC (P0.23 / J6.4)").await;
    }

    #[test]
    #[ignore]
    #[timeout(30)]
    async fn mosi_high() {
        let p = embassy_nrf::init(Default::default());
        hold_eink_pin_high(p.P0_21, p.P0_31, p.P1_06, "DIN (P0.21 / J6.5)").await;
    }

    #[test]
    #[ignore]
    #[timeout(30)]
    async fn sck_high() {
        let p = embassy_nrf::init(Default::default());
        hold_eink_pin_high(p.P0_19, p.P0_31, p.P1_06, "CLK (P0.19 / J6.6)").await;
    }

    async fn hold_eink_pin_high(
        pin: Peri<'static, impl Pin>,
        cs: Peri<'static, P0_31>,
        rst: Peri<'static, P1_06>,
        label: &str,
    ) {
        let _cs = Output::new(cs, Level::High, OutputDrive::HighDrive);
        let _rst = Output::new(rst, Level::High, OutputDrive::Standard);
        let signal = Output::new(pin, Level::High, OutputDrive::HighDrive);

        defmt::info!(
            "{} held high for 20 seconds. Measure at the HAT to GND.",
            label
        );
        Timer::after_secs(20).await;
        drop(signal);
        defmt::info!("Measurement complete. {} released.", label);
    }

    #[test]
    #[timeout(20)]
    async fn can() {
        let mut board = board::setup();
        defmt::unwrap!(board.can_listen.init().await, "CAN LISTEN init failed");
        defmt::unwrap!(board.can_obd2.init().await, "OBD2 CAN init failed");
        defmt::unwrap!(board.can_listen.wake().await, "CAN LISTEN wake failed");
        defmt::unwrap!(board.can_obd2.wake().await, "OBD2 CAN wake failed");

        let listen_to_obd2 = transfer(
            &mut board.can_listen,
            &mut board.can_obd2,
            "LISTEN -> OBD2",
            defmt::unwrap!(Frame::new(StandardId::new(0x123).unwrap(), b"LISTEN")),
        )
        .await;
        let obd2_to_listen = transfer(
            &mut board.can_obd2,
            &mut board.can_listen,
            "OBD2 -> LISTEN",
            defmt::unwrap!(Frame::new(StandardId::new(0x321).unwrap(), b"OBD2")),
        )
        .await;

        let listen_sleep = board.can_listen.sleep().await;
        let obd2_sleep = board.can_obd2.sleep().await;
        defmt::unwrap!(listen_sleep, "CAN LISTEN sleep failed");
        defmt::unwrap!(obd2_sleep, "OBD2 CAN sleep failed");
        defmt::assert!(listen_to_obd2 && obd2_to_listen, "CAN transfer failed");
    }

    async fn transfer(sender: &mut Can, receiver: &mut Can, direction: &str, frame: Frame) -> bool {
        if let Err(error) = sender.transmit(&frame).await {
            defmt::error!("{} transmit failed: {:?}", direction, error);
            return false;
        }

        let received = with_timeout(Duration::from_millis(200), async {
            loop {
                match receiver.receive().await {
                    Err(Error::RxFifoEmpty) => Timer::after_millis(1).await,
                    result => return result,
                }
            }
        })
        .await;

        match received {
            Ok(Ok(rx)) if rx.frame == ReceivedFrame::Classic(frame) => {
                defmt::info!("{} received {:?}", direction, frame);
                true
            }
            Ok(Ok(rx)) => {
                defmt::error!(
                    "{} expected {:?}, received {:?}",
                    direction,
                    frame,
                    rx.frame
                );
                false
            }
            Ok(Err(error)) => {
                defmt::error!("{} receive failed: {:?}", direction, error);
                false
            }
            Err(_) => {
                defmt::error!("{} timed out waiting for {:?}", direction, frame);
                false
            }
        }
    }
}
