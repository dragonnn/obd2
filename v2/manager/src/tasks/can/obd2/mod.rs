use core::{alloc, any::TypeId};

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Instant, Timer, with_timeout};
use embedded_can::{Frame as _, Id};
use heapless::index_map::{Entry, FnvIndexMap};
use hsmc::{Duration, statechart};
use mcp251xfd::{Frame, ReceivedFrame};
use types::{
    PidError,
    pids::{CanFrame, PidTrait},
};

mod charging;
mod ignition_off;
mod ignition_on;
pub mod refresh;
mod request;

use crate::{
    board::{Can, CanError},
    prelude::*,
};

pub struct Obd2 {
    can: Can,

    obd2_message_buffer: &'static mut heapless::Vec<u8, 4095>,
    obd2_pid_errors: FnvIndexMap<TypeId, usize, 32>,
    obd2_pid_errors_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods_disable: bool,
}

#[derive(Debug, Format)]
pub enum Obd2Error {
    Can(CanError),
    Parse,
    DataNotFound,
    FrameToShort,
}

impl From<CanError> for Obd2Error {
    fn from(error: CanError) -> Self {
        Self::Can(error)
    }
}

impl From<PidError> for Obd2Error {
    fn from(error: PidError) -> Self {
        Self::Parse
    }
}

impl Obd2 {
    pub fn new(can: Can) -> Self {
        static OBD2_MESSAGE_BUFFER_STATIC: static_cell::StaticCell<heapless::Vec<u8, 4095>> =
            static_cell::StaticCell::new();

        let obd2_message_buffer = OBD2_MESSAGE_BUFFER_STATIC.init_with(|| heapless::Vec::new());
        let obd2_pid_errors = FnvIndexMap::new();
        let obd2_pid_errors_periods = FnvIndexMap::new();
        let obd2_pid_periods = FnvIndexMap::new();

        Self {
            can,
            obd2_message_buffer,
            obd2_pid_errors_periods,
            obd2_pid_errors,
            obd2_pid_periods,
            obd2_pid_periods_disable: false,
        }
    }

    pub fn enable_obd2_pid_periods(&mut self) {
        self.obd2_pid_periods_disable = false;
    }

    pub fn disable_obd2_pid_periods(&mut self) {
        self.obd2_pid_periods_disable = true;
    }

    pub fn clear_pid_errors(&mut self) {
        self.obd2_pid_errors.clear();
        self.obd2_pid_errors_periods.clear();
    }

    pub async fn request_type<P: PidTrait>(&mut self) -> Result<P, Obd2Error> {
        let request = P::request();

        let obd2_data = self.request(&request).await?;

        let pid = P::from_bytes(&obd2_data)?;
        Ok(pid)
    }

    pub async fn handle_type<P: PidTrait + 'static>(&mut self) -> Result<Option<P>, Obd2Error> {
        if !self.obd2_pid_errors.is_empty() && self.obd2_pid_errors.iter().all(|(_, errors)| *errors >= 10) {
            warn!("too many errors, clearing errors");
            self.obd2_pid_errors.clear();
        }

        let type_id = TypeId::of::<P>();
        if let Some(period) = P::period() {
            if !self.obd2_pid_periods_disable {
                if let Some(last_time) = self.obd2_pid_periods.get(&type_id).map(|time| *time) {
                    if Duration::from(last_time.elapsed()) < period {
                        return Ok(None);
                    }
                }
                self.obd2_pid_periods.insert(type_id, Instant::now()).ok();
            }
        }
        let mut errors = self.obd2_pid_errors.get(&type_id).map(|errors| *errors).unwrap_or(0);
        let pid_type = core::any::type_name::<P>();
        let mut ret = Err(Obd2Error::DataNotFound);
        if errors < 10 {
            let timeout = embassy_time::Duration::try_from(P::timeout()).expect("PID timeout is too large");
            match with_timeout(timeout, self.request_type::<P>()).await {
                Ok(Ok(pid_result)) => {
                    embassy_time::Timer::after(embassy_time::Duration::from_millis(25)).await;
                    errors = 0;
                    ret = Ok(Some(pid_result));
                }
                Ok(Err(e)) => {
                    error!("error requesting PID {=str}: {}", pid_type, e);
                    errors += 1;
                }
                Err(_) => {
                    error!("timeout requesting PID {=str}", pid_type);
                    errors += 1;
                }
            }
        } else {
            ret = Ok(None);
            let last_time =
                self.obd2_pid_errors_periods.get(&type_id).map(|time| *time).unwrap_or(Instant::from_millis(0));
            if Duration::from(last_time.elapsed()) > P::errors_timeout() {
                error!("clearing errors for PID {=str} after cooldown", pid_type);
                errors = 0;
            }
            self.obd2_pid_errors_periods.insert(type_id, Instant::now()).ok();
        }

        self.obd2_pid_errors.insert(type_id, errors).ok();
        return ret;
    }

    pub async fn reset(&mut self) {
        match self.can.init().await {
            Ok(_) => self.wake().await,
            Err(err) => error!("obd2 can reinitialization failed: {}", err),
        }
    }

    pub async fn sleep(&mut self) {
        if let Err(err) = self.can.sleep().await {
            error!("obd2 can sleep failed");
        }
    }

    pub async fn wake(&mut self) {
        if let Err(err) = self.can.wake().await {
            error!("obd2 can wake failed: {}", err);
        }
    }
}

#[derive(Format, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Obd2PidSets {
    IgnitionOn,
    IgnitionOff,
    Charging,
    None,
}
#[derive(Debug, Clone)]
pub enum Obd2Event {
    SelectSet(Obd2PidSets),
}

pub struct Obd2Context {
    obd2: Obd2,

    car_event_sender: CarSender,
    telemetry_update_pid_sender: TelemetryUpdatePidSender,
}

impl Obd2Context {
    async fn read_pid<P: PidTrait + 'static>(&mut self) -> bool {
        match self.obd2.handle_type::<P>().await {
            Ok(Some(pid)) => {
                let pid = pid.into_event();
                self.telemetry_update_pid_sender.send(pid.clone()).await;
                self.car_event_sender.send(CarEvent::Obd2Pid(pid)).await.ok();
                true
            }
            Ok(None) => true,
            Err(_) => false,
        }
    }

    async fn send_pid_set_results(&self, set: Obd2PidSets, all_ok: bool, any_ok: bool) {
        notify_obd2_pids_refreshed();
        self.car_event_sender.send(CarEvent::Obd2PidSetResultAll(set, all_ok)).await.ok();
        self.car_event_sender.send(CarEvent::Obd2PidSetResultAny(set, any_ok)).await.ok();
    }
}

statechart! {
    Obd2State {
        context: Obd2Context;
        events: Obd2Event;
        default(Sleep);

        on(SelectSet(Obd2PidSets::IgnitionOn)) => IgnitionOn;
        on(SelectSet(Obd2PidSets::IgnitionOff)) => IgnitionOff;
        on(SelectSet(Obd2PidSets::Charging)) => Charging;
        on(SelectSet(Obd2PidSets::None)) => Sleep;

        state Sleep {
            entry: on_enter;
        }

        state IgnitionOn {
            entry: on_enter;
            on(every Duration::from_millis(110)) => read;
        }

        state IgnitionOff {
            entry: on_enter;
            on(every Duration::from_secs(1)) => read;
        }

        state Charging {
            entry: on_enter;
            on(every Duration::from_secs(1)) => read;
        }
    }
}

impl Obd2StateSleepActions for Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.sleep().await;
    }
}

pub const QN: usize = 8;

pub static EVENT_CHAN: Channel<CriticalSectionRawMutex, Obd2Event, QN> = Channel::new();

pub fn sender() -> Obd2StateSender {
    Obd2StateSender::from_channel(&EVENT_CHAN)
}

#[embassy_executor::task]
pub async fn run(mut obd2: Can) {
    Timer::after_millis(100).await;
    if let Err(err) = obd2.init().await {
        error!("obd2 can init failed: {}", err);
    }
    Timer::after_millis(100).await;

    info!("obd2 task");
    let ctx = Obd2Context {
        obd2: Obd2::new(obd2),
        car_event_sender: car_event_sender(),
        telemetry_update_pid_sender: telemetry_update_pid_sender(TelemetryPidSource::LocalCan),
    };
    let mut machine = Obd2State::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
