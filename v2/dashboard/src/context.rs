use dashmap::DashSet;
use std::sync::Arc;
use tokio::sync::{Mutex, broadcast, mpsc, watch};

use types::{Pid, PidKind, RxFrame};

use crate::can::obd2::{Obd2Event, Obd2PidSets};

const OBD2_PID_UPDATE_QUEUE: usize = 32;

#[derive(Clone)]
pub struct AppContext {
    pub obd2_pids: Arc<DashSet<Pid>>,
    obd2_pids_refreshed: watch::Sender<()>,
    pub radio_events: broadcast::Sender<RxFrame>,
    pub obd2_pid_updates: broadcast::Sender<Pid>,

    pub obd2_pids_events: mpsc::UnboundedSender<Obd2Event>,

    pub obd2_pid_debug: Arc<Mutex<Option<(Pid, Vec<Vec<u8>>)>>>,
}

pub struct AppContextHandles {
    pub obd2_pids_events: mpsc::UnboundedReceiver<Obd2Event>,
}

impl AppContext {
    pub fn new() -> (Self, AppContextHandles) {
        let (obd2_pids_refreshed, _) = watch::channel(());
        let (radio_events, _) = broadcast::channel(16);
        let (obd2_pid_updates, _) = broadcast::channel(OBD2_PID_UPDATE_QUEUE);

        let (obd2_pids_events_tx, obd2_pids_events_rx) = mpsc::unbounded_channel();

        let handles = AppContextHandles {
            obd2_pids_events: obd2_pids_events_rx,
        };

        (
            Self {
                obd2_pids: Arc::new(DashSet::new()),
                obd2_pids_refreshed,
                radio_events,
                obd2_pid_updates,

                obd2_pids_events: obd2_pids_events_tx,

                obd2_pid_debug: Arc::new(Mutex::new(None)),
            },
            handles,
        )
    }

    /// Stores the latest value for a PID variant, replacing any previous one.
    pub fn replace_obd2_pid(&self, pid: Pid) {
        // `Pid` hashes and compares by variant only, so a plain `insert`
        // would keep the stale value; drop it first.
        self.obd2_pids.remove(&pid);
        self.obd2_pids.insert(pid);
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
