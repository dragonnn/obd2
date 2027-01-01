use core::any::TypeId;

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Instant, Timer, with_timeout};
use heapless::index_map::FnvIndexMap;
use hsmc::{Duration, statechart};
use types::{Obd2Frame, PidError, pids::PidTrait};

mod charging;
mod ignition_off;
mod ignition_on;
pub mod refresh;
mod request;

use crate::{
    board::{Can, CanError},
    prelude::*,
};

const MAX_PID_ERRORS: u8 = 10;

pub struct Obd2 {
    can: Can,

    obd2_message_buffer: &'static mut heapless::Vec<u8, 4095>,
    // Consecutive failures and time of the last failed request.
    obd2_pid_errors: FnvIndexMap<TypeId, (u8, Instant), 32>,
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
        let obd2_pid_periods = FnvIndexMap::new();

        Self { can, obd2_message_buffer, obd2_pid_errors, obd2_pid_periods, obd2_pid_periods_disable: false }
    }

    pub fn enable_obd2_pid_periods(&mut self) {
        self.obd2_pid_periods_disable = false;
    }

    pub fn disable_obd2_pid_periods(&mut self) {
        self.obd2_pid_periods_disable = true;
    }

    pub fn clear_pid_errors(&mut self) {
        self.obd2_pid_errors.clear();
    }

    pub async fn request_type<P: PidTrait>(&mut self) -> Result<P, Obd2Error> {
        let request = P::request();

        let obd2_data = self.request(&request).await?;

        let pid = P::from_bytes(&obd2_data)?;
        Ok(pid)
    }

    pub async fn handle_type<P: PidTrait + 'static>(&mut self) -> Result<Option<P>, Obd2Error> {
        let type_id = TypeId::of::<P>();
        let errors = match self.obd2_pid_errors.get(&type_id) {
            Some(&(count, _)) if count < MAX_PID_ERRORS => count,
            Some(&(_, last_failure)) if Duration::from(last_failure.elapsed()) < P::errors_timeout() => {
                return Ok(None);
            }
            _ => 0,
        };

        if !self.obd2_pid_periods_disable
            && let Some(period) = P::period()
        {
            if let Some(last_time) = self.obd2_pid_periods.get(&type_id)
                && Duration::from(last_time.elapsed()) < period
            {
                return Ok(None);
            }
            self.obd2_pid_periods.insert(type_id, Instant::now()).ok();
        }

        let pid_type = core::any::type_name::<P>();
        let timeout = embassy_time::Duration::try_from(P::timeout()).expect("PID timeout is too large");
        match with_timeout(timeout, self.request_type::<P>()).await {
            Ok(Ok(pid)) => {
                self.obd2_pid_errors.swap_remove(&type_id);
                return Ok(Some(pid));
            }
            Ok(Err(e)) => error!("error requesting PID {=str}: {}", pid_type, e),
            Err(_) => error!("timeout requesting PID {=str}", pid_type),
        }

        self.obd2_pid_errors.insert(type_id, (errors + 1, Instant::now())).ok();
        Err(Obd2Error::DataNotFound)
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
    Custom(Obd2Frame),
}

pub struct Obd2Context {
    obd2: Obd2,

    car_event_sender: CarSender,
    telemetry_update_pid_sender: TelemetryUpdatePidSender,
    obd2_refresh_sender: Obd2RefreshSender,
    obd2_response_sender: Obd2ResponseSender,
}

impl Obd2Context {
    async fn read_pid<P: PidTrait + 'static>(&mut self) -> bool {
        match self.obd2.handle_type::<P>().await {
            Ok(Some(pid)) => {
                let pid = pid.into_event();
                self.telemetry_update_pid_sender.send(pid.clone()).await;
                self.car_event_sender.send(CarEvent::Obd2Pid(pid)).await.ok();
                Timer::after_millis(25).await;
                true
            }
            Ok(None) => true,
            Err(_) => {
                self.telemetry_update_pid_sender.send_error(P::into_error()).await;
                false
            }
        }
    }

    async fn send_pid_set_results(&self, set: Obd2PidSets, all_ok: bool, any_ok: bool) {
        self.obd2_refresh_sender.send(());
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
        on(Custom(frame: Obd2Frame)) => custom;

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

impl Obd2StateActions for Obd2StateActionContext<'_> {
    async fn custom(&mut self, frame: Obd2Frame) {
        let request = match frame.request() {
            Ok(request) => request,
            Err(response) => {
                error!("Invalid OBD2 request id={} len={}", frame.pid, frame.data.len());
                self.obd2_response_sender.send(response);
                return;
            }
        };
        let restore_sleep = !self.obd2.can.is_awake();
        if restore_sleep && let Err(err) = self.obd2.can.wake().await {
            error!("obd2 can wake failed: {}", err);
            self.obd2.sleep().await;
            return;
        }
        let timeout = embassy_time::Duration::try_from(Obd2Frame::REQUEST_TIMEOUT).unwrap();
        match with_timeout(timeout, self.obd2.request(&request)).await {
            Ok(Ok(data)) => match frame.response(data) {
                Some(response) => self.obd2_response_sender.send(response),
                None => warn!("OBD2 response too large: {} bytes", data.len()),
            },
            Ok(Err(err)) => warn!("OBD2 request id={} failed: {}", frame.pid, err),
            Err(_) => warn!("OBD2 request id={} timed out", frame.pid),
        }
        if restore_sleep {
            self.obd2.sleep().await;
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
        obd2_refresh_sender: obd2_refresh_sender(),
        obd2_response_sender: obd2_response_sender(),
    };
    let mut machine = Obd2State::new(ctx, &EVENT_CHAN);
    machine.run().await.unwrap();
    // `into_context()` still works after Embassy run exits cleanly.
    let _ctx = machine.into_context();
}
