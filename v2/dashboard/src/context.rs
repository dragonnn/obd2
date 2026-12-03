use dashmap::DashSet;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::sync::{Mutex, watch};

use types::{Pid, PidKind};

use crate::can::obd2::Obd2Event;

#[derive(Clone)]
pub struct AppContext {
    pub obd2_pids: Arc<DashSet<Pid>>,
    pub obd2_pids_refreshed: watch::Receiver<()>,

    pub obd2_pids_events: mpsc::UnboundedSender<Obd2Event>,

    pub obd2_pid_debug: Arc<Mutex<Option<(Pid, Vec<Vec<u16>>)>>>,
}

pub struct AppContextHandles {
    pub obd2_pids_refreshed: watch::Sender<()>,
    pub obd2_pids_events: mpsc::UnboundedReceiver<Obd2Event>,
}

impl AppContext {
    pub fn new() -> (Self, AppContextHandles) {
        let (obd2_pids_refreshed_tx, obd2_pids_refreshed_rx) = watch::channel(());

        let (obd2_pids_events_tx, obd2_pids_events_rx) = mpsc::unbounded_channel();

        let handles = AppContextHandles {
            obd2_pids_refreshed: obd2_pids_refreshed_tx,
            obd2_pids_events: obd2_pids_events_rx,
        };

        (
            Self {
                obd2_pids: Arc::new(DashSet::new()),
                obd2_pids_refreshed: obd2_pids_refreshed_rx,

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

    pub fn select_obd2_debug_pid(&self, pid: PidKind) {
        self.obd2_pids_events
            .send(Obd2Event::SelectSet(crate::can::obd2::Obd2PidSets::Debug(
                pid,
            )));
    }
}
