use core::any::TypeId;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::Instant;
use embedded_can::{Frame as _, Id};
use heapless::index_map::{Entry, FnvIndexMap};
use hsmc::Duration;
use hsmc::statechart;
use mcp251xfd::{Frame, ReceivedFrame};
use types::pids::CanFrame;

use crate::prelude::*;

use crate::board::{Can, CanError};

pub struct Obd2 {
    can: Can,

    obd2_message_buffer: &'static mut heapless::Vec<u8, 4095>,
    obd2_pid_errors: FnvIndexMap<TypeId, usize, 32>,
    obd2_pid_errors_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods: FnvIndexMap<TypeId, Instant, 32>,
    obd2_pid_periods_disable: bool,
}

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

    async fn request<'a>(&'a mut self, request: &CanFrame) -> Result<&'a [u8], Obd2Error> {
        self.can.reset_rx_fifo().await?;
        let flow_control = unwrap!(Frame::new(
            request.id(),
            &[0x30, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]
        ));
        let request = unwrap!(if request.is_remote_frame() {
            Frame::new_remote(request.id(), request.dlc())
        } else {
            Frame::new(request.id(), request.data())
        });
        self.can.transmit(&request).await?;
        //info!("obd2 request sent");
        let obd2_data: Option<&[u8]>;
        let mut obd2_message_length = None;
        let mut obd2_message_id = 0;
        let request_id_raw = match request.id() {
            Id::Standard(id) => i32::from(id.as_raw()),
            Id::Extended(id) => id.as_raw() as i32,
        };
        let expected_response_id = request_id_raw + 8;

        let mut got_any_valid_frame = false;

        'outer: loop {
            loop {
                let rx = match self.can.receive().await {
                    Ok(rx) => rx,
                    Err(CanError::RxFifoEmpty) => break,
                    Err(error) => return Err(error.into()),
                };
                let ReceivedFrame::Classic(can_frame) = rx.frame else {
                    continue;
                };
                let frame_id_raw = match can_frame.id() {
                    Id::Standard(id) => i32::from(id.as_raw()),
                    Id::Extended(id) => id.as_raw() as i32,
                };
                let payload = can_frame.data();
                let is_expected = if request_id_raw == 0x7DF {
                    (0x7E8..=0x7EF).contains(&frame_id_raw)
                } else {
                    frame_id_raw == expected_response_id
                };
                if !is_expected {
                    warn!(
                        "unexpected CAN ID: {=i32:#06x}, expected {=i32:#06x}, data: {=[u8]:#04x}",
                        frame_id_raw, expected_response_id, payload
                    );
                    continue;
                }

                if payload.is_empty() {
                    continue;
                }
                // Keep the eight-byte input used by the existing ISO-TP parser.
                let mut data = [0; 8];
                data[..payload.len()].copy_from_slice(payload);
                let obd2_frame_type = data[0] & 0xF0;

                match obd2_frame_type {
                    0x02 | 0x04 | 0x00 => {
                        //internal_debug!("single frame {:x?}", data);
                        self.obd2_message_buffer.clear();
                        let _ = self.obd2_message_buffer.extend_from_slice(&data);
                        obd2_data = Some(self.obd2_message_buffer.as_slice());
                        got_any_valid_frame = true;
                        break 'outer;
                    }
                    0x10 => {
                        self.obd2_message_buffer.clear();
                        obd2_message_length =
                            Some(((data[0] & 0x0F) as usize) << 8 | data[1] as usize);
                        //internal_debug!("first frame {:x?}", data);
                        self.can.transmit(&flow_control).await?;

                        unwrap!(self.obd2_message_buffer.extend_from_slice(&data[2..]).ok());

                        got_any_valid_frame = true;

                        obd2_message_id = 0;
                    }
                    0x30 => {
                        let _timeout_ms = data[2];
                        got_any_valid_frame = true;
                    }
                    0x20 => {
                        //internal_debug!("consecutive frame {:x?}", data);
                        if let Some(obd2_message_length) = obd2_message_length {
                            let new_obd2_message_id = data[0] & 0x0F;
                            if new_obd2_message_id == obd2_message_id + 1 {
                                unwrap!(
                                    self.obd2_message_buffer.extend_from_slice(&data[1..]).ok()
                                );
                                //unwrap!(self.obd2_message_buffer.extend_from_slice(&data));
                                if self.obd2_message_buffer.len() >= obd2_message_length {
                                    //self.obd2_message_buffer.truncate(obd2_message_length);
                                    obd2_data = Some(self.obd2_message_buffer.as_slice());
                                    //info!("got last consecutive frame: {}", new_obd2_message_id);
                                    break 'outer;
                                }
                                got_any_valid_frame = true;
                                obd2_message_id = new_obd2_message_id;
                            } else {
                                error!(
                                    "consecutive frame id mismatch: {} != {}",
                                    new_obd2_message_id, obd2_message_id
                                );
                            }
                        } else {
                            error!("no first frame");
                        }
                    }
                    _ => {
                        if data[0] == 0x03 {
                            //internal_debug!("single frame in 0x03 {:x?}", data);
                            self.obd2_message_buffer.clear();
                            if self.obd2_message_buffer.extend_from_slice(&data).is_err() {
                                error!("frame too long for buffer");
                            }
                            obd2_data = Some(self.obd2_message_buffer.as_slice());
                            break 'outer;
                        } else {
                            error!("unknown frame: {} {=[u8]:#04x}", obd2_frame_type, payload);
                        }
                    }
                }
            }
            while embassy_time::with_timeout(
                if got_any_valid_frame {
                    embassy_time::Duration::from_millis(100)
                } else {
                    embassy_time::Duration::from_millis(50)
                },
                self.can.interrupt(),
            )
            .await
            .is_err()
            {}
        }

        if let Some(obd2_data) = obd2_data {
            //info!("obd2 request done");
            Ok(obd2_data)
        } else {
            error!("no obd2_data found");
            Err(Obd2Error::DataNotFound)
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

    pub async fn handle_types<P: types::pids::PidTrait>(&mut self) -> bool {
        todo!()
    }

    pub async fn reset(&mut self) {
        self.can.init().await.ok();
    }

    pub async fn sleep(&mut self) {
        if let Err(err) = self.can.sleep().await {
            error!("obd2 can sleep failed");
        }
    }

    pub async fn wake(&mut self) {
        if let Err(err) = self.can.wake().await {
            error!("obd2 can sleep failed");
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

impl Obd2StateIgnitionOnActions for Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.wake().await;
        self.obd2.enable_obd2_pid_periods();
    }

    async fn read(&mut self) {
        let mut all_ok = true;
        let mut any_ok = false;

        let ret = self.obd2.handle_types::<types::BmsPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::TransaxlePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::IceTemperaturePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::IceFuelRatePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::VehicleSpeedPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::HybridDcDcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::IcuPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::Icu2Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::Icu3Pid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::IceEnginePid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::OnBoardChargerPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::Icu1Smk>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        let ret = self.obd2.handle_types::<types::AcPid>().await;
        all_ok = ret && all_ok;
        any_ok = ret || any_ok;

        if !any_ok {
            error!("obd2 pid error in handle_ignition_on");
            self.obd2.reset().await;
        }
    }
}

impl Obd2StateIgnitionOffActions for Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.wake().await;
        self.obd2.disable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        self.obd2.clear_pid_errors();

        let mut ret = true;
        ret = self.obd2.handle_types::<types::IcuPid>().await && ret;
        ret = self.obd2.handle_types::<types::Icu2Pid>().await && ret;
        ret = self.obd2.handle_types::<types::Icu3Pid>().await && ret;
        ret = self.obd2.handle_types::<types::Icu1Smk>().await && ret;
        //ignore obc charger error in ignition off
        self.obd2.handle_types::<types::OnBoardChargerPid>().await;

        info!("ignition off result: {:?}", ret);
    }
}

impl Obd2StateChargingActions for Obd2StateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.obd2.wake().await;
        self.obd2.disable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        self.obd2.clear_pid_errors();

        let mut ret = true;
        ret = self.obd2.handle_types::<types::BmsPid>().await && ret;
        ret = self.obd2.handle_types::<types::IceTemperaturePid>().await && ret;
        ret = self.obd2.handle_types::<types::IcuPid>().await && ret;
        ret = self.obd2.handle_types::<types::Icu2Pid>().await && ret;
        ret = self.obd2.handle_types::<types::Icu3Pid>().await && ret;
        ret = self.obd2.handle_types::<types::OnBoardChargerPid>().await && ret;
        ret = self.obd2.handle_types::<types::Icu1Smk>().await && ret;

        info!("charging read result: {:?}", ret);
    }
}

pub const QN: usize = 8;

pub static EVENT_CHAN: Channel<CriticalSectionRawMutex, Obd2Event, QN> = Channel::new();

pub fn sender() -> Obd2StateSender {
    Obd2StateSender::from_channel(&EVENT_CHAN)
}

#[embassy_executor::task]
pub async fn run(mut obd2: Can) {
    info!("obd2 task");
    if let Err(err) = obd2.sleep().await {
        error!("can obd2 sleep failed")
    }
}
