//! Shared tokio runtime for the dashboard's background work.
//!
//! The Slint event loop owns the main thread, so everything asynchronous runs
//! on this runtime, which starts with the UART RPC client as a task.

use std::error::Error;

use tokio::runtime::{Builder, Runtime};
use tracing::info;

use crate::can::obd2;
use crate::can::obd2::Obd2Event;
use crate::rpc;

use crate::prelude::*;

pub fn start(
    app_context: AppContext,
    obd2_pids_refreshed: watch::Sender<()>,
    obd2_pids_events: mpsc::UnboundedReceiver<Obd2Event>,
) -> Result<Runtime, Box<dyn Error>> {
    let runtime = Builder::new_multi_thread().enable_all().build()?;

    runtime.spawn(async move {
        tokio::spawn(rpc::start());
        tokio::spawn(obd2::start(
            app_context.clone(),
            obd2_pids_refreshed,
            obd2_pids_events,
        ));
    });
    info!("tokio runtime started");

    // The caller keeps the runtime alive; dropping it would cancel its tasks.
    Ok(runtime)
}
