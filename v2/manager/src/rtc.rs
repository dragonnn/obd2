use core::cell::RefCell;

use chrono::{Datelike, NaiveDate, NaiveTime, TimeDelta, Weekday};
use embassy_nrf::{
    Peri, interrupt,
    peripherals::RTC2,
    rtc::{CompareChannel, Interrupt, Rtc},
};
use embassy_sync::blocking_mutex::CriticalSectionMutex;
use types::GnssFix;

use crate::persist::Clock;

const TICKS_PER_SECOND: u32 = 32768;

static RTC: CriticalSectionMutex<RefCell<Option<(Rtc<'static>, Clock)>>> =
    CriticalSectionMutex::new(RefCell::new(None));

pub fn init(p_rtc: Peri<'static, RTC2>, clock: Clock) {
    info!("RTC starting at {} seconds", clock.seconds());
    let mut rtc = Rtc::new(p_rtc, 0).unwrap();
    rtc.set_compare(CompareChannel::_0, TICKS_PER_SECOND).unwrap();
    rtc.enable_event(Interrupt::Compare0);
    RTC.lock(|slot| {
        rtc.enable_interrupt(Interrupt::Compare0, true);
        rtc.enable();
        *slot.borrow_mut() = Some((rtc, clock));
    });
}

pub fn set_rtc_time_utc(fix: &GnssFix) {
    let Some(date) = NaiveDate::from_ymd_opt(fix.year.into(), fix.month.into(), fix.day.into()) else {
        return;
    };
    let Some(time) = date.and_hms_opt(fix.hour.into(), fix.minute.into(), fix.seconds.into()) else {
        return;
    };
    let ts = time.and_utc().timestamp();
    if ts <= 0 || fix.ms >= 1000 {
        return;
    }
    // CET/CEST changes at 01:00 UTC on the last Sundays of March and October.
    let transition = |month| {
        NaiveDate::from_ymd_opt(date.year(), month, 31)
            .unwrap()
            .week(Weekday::Sun)
            .first_day()
            .and_hms_opt(1, 0, 0)
            .unwrap()
    };
    let offset_hours = if (transition(3)..transition(10)).contains(&time) { 2 } else { 1 };
    RTC.lock(|slot| {
        if let Some((rtc, clock)) = slot.borrow_mut().as_mut() {
            // Align the first tick with the next UTC second.
            let ticks = TICKS_PER_SECOND * (1000 - u32::from(fix.ms)) / 1000;
            let next = (rtc.read() + ticks) & 0x00ff_ffff;
            rtc.set_compare(CompareChannel::_0, next).unwrap();
            rtc.reset_event(Interrupt::Compare0);
            clock.set(ts as u64, offset_hours);
        }
    });
}

pub fn get_rtc_time_local() -> NaiveTime {
    let (seconds, offset) = RTC.lock(|slot| {
        let state = slot.borrow();
        let (_, clock) = state.as_ref().expect("RTC2 initialized before tasks start");
        (clock.seconds(), clock.offset_hours())
    });
    NaiveTime::MIN + TimeDelta::seconds((seconds % 86_400) as i64) + TimeDelta::hours(offset.into())
}

#[interrupt]
fn RTC2() {
    RTC.lock(|slot| {
        if let Some((rtc, clock)) = slot.borrow_mut().as_mut()
            && rtc.is_event_triggered(Interrupt::Compare0)
        {
            // Schedule from the previous compare so ISR latency does not accumulate.
            let previous = rtc.regs().cc(0).read().compare();
            rtc.set_compare(CompareChannel::_0, (previous + TICKS_PER_SECOND) & 0x00ff_ffff).unwrap();
            rtc.reset_event(Interrupt::Compare0);
            clock.tick();
        }
    });
}
