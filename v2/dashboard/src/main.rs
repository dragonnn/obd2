#[macro_use]
extern crate tracing;

use std::error::Error;
use std::thread;

use shutdown::Action;
use signal_hook::consts::{SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

slint::include_modules!();

mod board;
mod can;
mod context;
mod logging;
mod prelude;
mod rpc;
mod runtime;
mod sd;
mod shutdown;
mod ui;
mod wifi;

fn main() -> Result<(), Box<dyn Error>> {
    // Install the process-wide logger first so every thread, including Slint
    // and the plain threads below, is traced from the start.
    let logs = logging::LogBuffer::new();
    tracing::subscriber::set_global_default(logging::subscriber(logs.clone()))?;

    // Set the backend environment before starting the runtime's threads.
    board::configure_backend();
    let (app_context, handles) = context::AppContext::new();

    let shutdown = app_context.shutdown.clone();
    let mut signals = Signals::new([SIGINT, SIGQUIT, SIGTERM])?;
    thread::spawn(move || {
        if signals.forever().next().is_some() {
            shutdown.request(Action::Exit);
        }
    });

    let runtime = runtime::start(app_context.clone(), handles)?;
    board::install_platform()?;
    let ui = AppWindow::new()?;
    ui.set_brightness(board::read_brightness());

    let ui_handle = ui.as_weak();
    ui.on_request_increase_value(move || {
        let ui = ui_handle.unwrap();
        ui.set_counter(ui.get_counter() + 1);
    });

    ui.on_brightness_changed(board::write_brightness);

    // Let futures on Slint's main thread use the runtime's Tokio timers.
    let guard = runtime.enter();
    let _shutdown = ui::bind_shutdown_to_ui(&app_context, &ui);
    let _log_feed = ui::bind_logs_to_ui(&logs, &ui);
    let _ui_feed = ui::bind_obd2_to_ui(app_context.clone(), &ui);
    let _wifi_feed = ui::bind_wifi_to_ui(&app_context, &ui);
    let _sd_feed = ui::bind_sd_to_ui(&app_context, &ui);
    let _radio_feed = ui::bind_radio_to_ui(&app_context, &ui);

    // Queue behind the first framebuffer pan so the handoff shows the intact logo.
    ui.as_weak()
        .upgrade_in_event_loop(|ui| ui.set_reveal_dashboard(true))?;
    let result = ui.run();

    // Let in-flight blocking work (including SD writes) finish before Linux
    // starts unmounting filesystems. The last logo stays on fb0.
    drop(guard);
    drop(runtime);
    if let Some(action) = app_context.shutdown.action() {
        board::finish(action)?;
    }
    result?;

    Ok(())
}
