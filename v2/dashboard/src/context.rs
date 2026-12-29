use dashmap::DashSet;
use std::sync::Arc;
use tokio::sync::{Mutex, broadcast, mpsc, watch};

use types::{Pid, PidError, PidKind, RxFrame};

use crate::can::obd2::{Obd2Event, Obd2PidSets};
use crate::sd::{SdCard, SdEvent, SdHandles, SdSnapshot};
use crate::shutdown::{Shutdown, ShutdownGuard};
use crate::wifi::{WifiEvent, WifiSnapshot};

const OBD2_PID_UPDATE_QUEUE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModemBattery {
    pub voltage: f32,
    pub low_voltage: bool,
    pub soc: u8,
    pub charging: bool,
}

#[derive(Clone)]
pub struct AppContext {
    pub shutdown: Arc<Shutdown>,
    pub sd: SdCard,
    pub sd_events: mpsc::UnboundedSender<SdEvent>,
    pub sd_updates: watch::Sender<SdSnapshot>,
    pub wifi_events: mpsc::UnboundedSender<WifiEvent>,
    pub wifi_updates: watch::Sender<WifiSnapshot>,
    pub obd2_pids: Arc<DashSet<Pid>>,
    obd2_pids_refreshed: watch::Sender<()>,
    pub radio_events: broadcast::Sender<RxFrame>,
    pub radio_tx: watch::Sender<bool>,
    pub radio_rx: watch::Sender<bool>,
    pub gps_active: watch::Sender<bool>,
    pub modem_signal: watch::Sender<Option<u16>>,
    pub modem_battery: watch::Sender<Option<ModemBattery>>,
    pub obd2_pid_updates: broadcast::Sender<Result<Pid, PidError>>,

    pub obd2_pids_events: mpsc::UnboundedSender<Obd2Event>,

    pub obd2_pid_debug: Arc<Mutex<Option<(Pid, Vec<Vec<u8>>)>>>,
}

pub struct AppContextHandles {
    pub sd_events: SdHandles,
    pub wifi_events: mpsc::UnboundedReceiver<WifiEvent>,
    pub obd2_pids_events: mpsc::UnboundedReceiver<Obd2Event>,
}

impl AppContext {
    pub fn new() -> (Self, AppContextHandles) {
        let (obd2_pids_refreshed, _) = watch::channel(());
        let (radio_events, _) = broadcast::channel(16);
        let (obd2_pid_updates, _) = broadcast::channel(OBD2_PID_UPDATE_QUEUE);

        let (obd2_pids_events_tx, obd2_pids_events_rx) = mpsc::unbounded_channel();

        let (wifi_events, wifi_rx) = mpsc::unbounded_channel();
        let (wifi_updates, _) = watch::channel(WifiSnapshot::default());
        let (sd, sd_events, sd_handles) = SdCard::new();
        let handles = AppContextHandles {
            sd_events: sd_handles,
            wifi_events: wifi_rx,
            obd2_pids_events: obd2_pids_events_rx,
        };

        (
            Self {
                shutdown: Arc::default(),
                sd,
                sd_events,
                sd_updates: watch::Sender::new(SdSnapshot::default()),
                wifi_events,
                wifi_updates,
                obd2_pids: Arc::new(DashSet::new()),
                obd2_pids_refreshed,
                radio_events,
                radio_tx: watch::Sender::new(false),
                radio_rx: watch::Sender::new(false),
                gps_active: watch::Sender::new(false),
                modem_signal: watch::Sender::new(None),
                modem_battery: watch::Sender::new(None),
                obd2_pid_updates,

                obd2_pids_events: obd2_pids_events_tx,

                obd2_pid_debug: Arc::new(Mutex::new(None)),
            },
            handles,
        )
    }

    /// Acquire before spawning and move the guard into the task. None means
    /// the shutdown wait has finished and no more work should start.
    pub fn shutdown_guard(&self) -> Option<ShutdownGuard> {
        self.shutdown.guard()
    }

    /// Stores the latest value for a PID variant, replacing any previous one.
    pub fn replace_obd2_pid(&self, pid: Pid) {
        // `Pid` hashes and compares by variant only, so a plain `insert`
        // would keep the stale value; drop it first.
        self.obd2_pids.remove(&pid);
        self.obd2_pids.insert(pid);
    }

    pub async fn update_obd2_pid(
        &self,
        result: Result<Pid, PidError>,
        frames: Option<Vec<Vec<u8>>>,
    ) {
        match &result {
            Ok(pid) => {
                self.replace_obd2_pid(pid.clone());
                if let Some(frames) = frames {
                    *self.obd2_pid_debug.lock().await = Some((pid.clone(), frames));
                }
            }
            Err(error) => {
                if let Some(kind) = error.kind() {
                    self.obd2_pids.retain(|pid| PidKind::from(pid) != kind);
                    self.obd2_pid_debug
                        .lock()
                        .await
                        .take_if(|(pid, _)| PidKind::from(&*pid) == kind);
                }
            }
        }
        let _ = self.obd2_pid_updates.send(result);
    }

    pub fn notify_obd2_pids_refreshed(&self) {
        let _ = self.obd2_pids_refreshed.send(());
    }

    pub fn subscribe_to_obd2_refreshes(&self) -> watch::Receiver<()> {
        self.obd2_pids_refreshed.subscribe()
    }

    pub fn select_obd2_debug_pid(&self, pid: PidKind) {
        let _ = self
            .obd2_pids_events
            .send(Obd2Event::SelectSet(Obd2PidSets::Debug(pid)));
    }
}
