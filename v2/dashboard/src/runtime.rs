//! Shared tokio runtime for the dashboard's background work.
//!
//! The Slint event loop owns the main thread, so everything asynchronous runs
//! on this runtime, which starts with the UART RPC client as a task.

use std::error::Error;

use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::can::obd2;
use crate::context::AppContextHandles;
use crate::rpc;
use crate::sd;
use crate::wifi;

use crate::prelude::*;

pub fn start(
    app_context: AppContext,
    handles: AppContextHandles,
) -> Result<Runtime, Box<dyn Error>> {
    let runtime = Builder::new_multi_thread().enable_all().build()?;

    runtime.spawn(async move {
        // Keep the manager's UART probes alive through the closing animation.
        tokio::spawn(rpc::start(app_context.clone()));
        let token = app_context.shutdown.token.clone();
        spawn_worker(
            &token,
            obd2::start(app_context.clone(), handles.obd2_pids_events),
        );

        // Give Slint a head start on the first frame before SD and Wi-Fi I/O.
        #[cfg(feature = "board-kms")]
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        spawn_worker(&token, sd::start(app_context.clone(), handles.sd_events));
        spawn_worker(&token, wifi::start(app_context, handles.wifi_events));
    });
    info!("tokio runtime started");

    // The caller keeps the runtime alive; dropping it would cancel its tasks.
    Ok(runtime)
}

fn spawn_worker(token: &CancellationToken, worker: impl Future<Output = ()> + Send + 'static) {
    tokio::spawn(token.clone().run_until_cancelled_owned(worker));
}
