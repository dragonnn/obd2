//! Shared tokio runtime for the dashboard's background work.
//!
//! The Slint event loop owns the main thread, so everything asynchronous runs
//! on this runtime, which starts with the UART RPC client as a task.

use std::error::Error;

use tokio::runtime::{Builder, Runtime};
use tracing::info;

use crate::rpc;

pub fn start() -> Result<Runtime, Box<dyn Error>> {
    let runtime = Builder::new_multi_thread()
        .enable_all()
        .build()?;

    runtime.spawn(rpc::start());
    info!("tokio runtime started");

    // The caller keeps the runtime alive; dropping it would cancel its tasks.
    Ok(runtime)
}
