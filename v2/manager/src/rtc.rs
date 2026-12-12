use core::cell::RefCell;

use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, TimeDelta, Weekday};
use embassy_nrf::{
    Peri, interrupt,
    peripherals::RTC2,
    rtc::{CompareChannel, Interrupt, Rtc},
};
use embassy_sync::blocking_mutex::CriticalSectionMutex;
use types::GnssFix;

use crate::persist;

const TICKS_PER_SECOND: u32 = 32768;

static RTC: CriticalSectionMutex<RefCell<Option<Rtc<'static>>>> = CriticalSectionMutex::new(RefCell::new(None));

pub fn init(p_rtc: Peri<'static, RTC2>) {
    if let Some(ts) = persist::restore_time() {
        info!("RTC restored UTC timestamp {}", ts);
    }

    let mut rtc = Rtc::new(p_rtc, 0).unwrap();
    rtc.set_compare(CompareChannel::_0, TICKS_PER_SECOND).unwrap();
    rtc.enable_event(Interrupt::Compare0);
    RTC.lock(|slot| {
        rtc.enable_interrupt(Interrupt::Compare0, true);
        rtc.enable();
        *slot.borrow_mut() = Some(rtc);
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
    RTC.lock(|slot| {
        if let Some(rtc) = slot.borrow_mut().as_mut() {
            // Align the first tick with the next UTC second.
            let ticks = TICKS_PER_SECOND * (1000 - u32::from(fix.ms)) / 1000;
            let next = (rtc.read() + ticks) & 0x00ff_ffff;
            rtc.set_compare(CompareChannel::_0, next).unwrap();
            rtc.reset_event(Interrupt::Compare0);
            persist::save_time(ts as u64);
        }
    });
}

pub fn get_rtc_time_utc() -> Option<DateTime<chrono::Utc>> {
    DateTime::from_timestamp(persist::restore_time()?.try_into().ok()?, 0)
}

pub fn get_rtc_time_local() -> Option<NaiveTime> {
    let utc = get_rtc_time_utc()?.naive_utc();
    // CET/CEST changes at 01:00 UTC on the last Sundays of March and October.
    let transition =
        |month| NaiveDate::from_ymd_opt(utc.year(), month, 31)?.week(Weekday::Sun).first_day().and_hms_opt(1, 0, 0);
    let summer = (transition(3)?..transition(10)?).contains(&utc);
    Some(utc.time() + TimeDelta::hours(if summer { 2 } else { 1 }))
}

#[interrupt]
fn RTC2() {
    RTC.lock(|slot| {
        if let Some(rtc) = slot.borrow_mut().as_mut() {
            if rtc.is_event_triggered(Interrupt::Compare0) {
                // Schedule from the previous compare so ISR latency does not accumulate.
                let previous = rtc.regs().cc(0).read().compare();
                rtc.set_compare(CompareChannel::_0, (previous + TICKS_PER_SECOND) & 0x00ff_ffff).unwrap();
                rtc.reset_event(Interrupt::Compare0);
                if let Some(ts) = persist::restore_time() {
                    persist::save_time(ts + 1);
                }
            }
        }
    });
}
