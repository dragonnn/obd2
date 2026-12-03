use dashmap::DashSet;
use std::sync::Arc;
use tokio::sync::{Mutex, watch};

use types::{Pid, PidKind};

#[derive(Clone)]
pub struct AppContext {
    pub obd2_pids: Arc<DashSet<Pid>>,
    pub obd2_pids_refreshed: Arc<watch::Receiver<()>>,

    pub obd2_pid_debug_select: Arc<Mutex<Option<PidKind>>>,
}

pub struct AppContextHandles {
    pub obd2_pids_refreshed: watch::Sender<()>,
}

impl AppContext {
    pub fn new() -> (Self, AppContextHandles) {
        let (obd2_pids_refreshed_tx, obd2_pids_refreshed_rx) = watch::channel(());

        let handles = AppContextHandles {
            obd2_pids_refreshed: obd2_pids_refreshed_tx,
        };

        (
            Self {
                obd2_pids: Arc::new(DashSet::new()),
                obd2_pids_refreshed: Arc::new(obd2_pids_refreshed_rx),

                obd2_pid_debug_select: Arc::new(Mutex::new(None)),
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
}
