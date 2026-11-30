use std::time::Instant;

use chrono::{DateTime, Local};
use egui_probe::{egui, EguiProbe, Probe};
use embedded_can::{Frame, Id};
use types::pids::{
    AcPid, BmsPid, HybridDcDcPid, IceEnginePid, IceFuelRatePid, IceTemperaturePid, Icu1Smk,
    Icu2Pid, Icu3Pid, IcuPid, OnBoardChargerPid, PidTrait, TransaxlePid, VehicleSpeedPid,
};

use crate::config::{ConsecutiveResponse, RawResponse};

#[derive(Clone, Copy)]
enum Framing {
    Single,
    Consecutive,
}

pub struct RequestTime {
    pub local: DateTime<Local>,
    pub instant: Instant,
    pub response_enabled: bool,
}

pub struct PidEntry {
    pub name: &'static str,
    pub request_id: u32,
    pub request: Vec<u8>,
    pub enabled: bool,
    pub last_requested: Option<RequestTime>,
    framing: Framing,
    value: Box<dyn EditablePid + Send>,
}

trait EditablePid {
    fn edit(&mut self, ui: &mut egui::Ui);
    fn response_bytes(&self) -> Vec<u8>;
}

impl<T: PidTrait + EguiProbe> EditablePid for T {
    fn edit(&mut self, ui: &mut egui::Ui) {
        Probe::new(self).show(ui);
    }

    fn response_bytes(&self) -> Vec<u8> {
        self.to_bytes()
    }
}

impl PidEntry {
    fn new<T: PidTrait + EguiProbe + Send + 'static>(
        name: &'static str,
        framing: Framing,
        value: T,
    ) -> Self {
        let frame = T::request();
        let request_id = match frame.id() {
            Id::Standard(id) => u32::from(id.as_raw()),
            Id::Extended(id) => id.as_raw(),
        };
        // The first byte gives the payload length of these single-frame requests.
        let request = frame.data()[..=usize::from(frame.data()[0])].to_vec();
        Self {
            name,
            request_id,
            request,
            enabled: true,
            last_requested: None,
            framing,
            value: Box::new(value),
        }
    }

    pub fn edit(&mut self, ui: &mut egui::Ui) {
        self.value.edit(ui);
    }

    pub fn matches(&self, can_id: u32, message: &[u8]) -> bool {
        self.request_id == can_id && message.starts_with(&self.request)
    }

    pub fn respond(&mut self) -> Vec<RawResponse> {
        self.last_requested = Some(RequestTime {
            local: Local::now(),
            instant: Instant::now(),
            response_enabled: self.enabled,
        });
        if !self.enabled {
            return Vec::new();
        }

        let can_id = match self.request_id {
            0x7df => 0x7e8,
            request_id => request_id + 8,
        };
        let message = self.value.response_bytes();
        match self.framing {
            Framing::Single => vec![RawResponse { can_id, message }],
            Framing::Consecutive => ConsecutiveResponse { can_id, message }.into_raw_responses(),
        }
    }
}

pub fn entries() -> [Vec<PidEntry>; 4] {
    use Framing::{Consecutive, Single};

    [
        vec![
            PidEntry::new("A/C", Consecutive, AcPid::default()),
            PidEntry::new(
                "ICE coolant temperature",
                Single,
                IceTemperaturePid::default(),
            ),
            PidEntry::new("ICE fuel rate", Single, IceFuelRatePid::default()),
            PidEntry::new("ICE engine", Single, IceEnginePid::default()),
        ],
        vec![
            PidEntry::new(
                "Battery management",
                Consecutive,
                BmsPid {
                    // Start within the probe ranges so opening the editor doesn't change the response.
                    hv_dc_voltage: 320.0,
                    hv_min_cell_voltage: 3.5,
                    hv_max_cell_voltage: 3.5,
                    ..BmsPid::default()
                },
            ),
            PidEntry::new("ICU smart key", Consecutive, Icu1Smk::default()),
            PidEntry::new("Hybrid DC/DC", Single, HybridDcDcPid::default()),
        ],
        vec![
            PidEntry::new("ICU doors and ignition", Consecutive, Icu2Pid::default()),
            PidEntry::new("ICU battery warnings", Consecutive, IcuPid::default()),
            PidEntry::new("ICU charger wakeup", Consecutive, Icu3Pid::default()),
        ],
        vec![
            PidEntry::new(
                "On-board charger",
                Consecutive,
                OnBoardChargerPid::default(),
            ),
            PidEntry::new("Transaxle", Consecutive, TransaxlePid::default()),
            PidEntry::new("Vehicle speed", Single, VehicleSpeedPid::default()),
        ],
    ]
}
