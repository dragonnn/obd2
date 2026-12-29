#[macro_use]
extern crate tracing;

use std::error::Error;
use std::thread;

use shutdown::Action;
use signal_hook::consts::{SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

slint::include_modules!();

mod board;
mod brightness;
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
    runtime.block_on(board::install_platform())?;
    let ui = AppWindow::new()?;

    let ui_handle = ui.as_weak();
    ui.on_request_increase_value(move || {
        let ui = ui_handle.unwrap();
        ui.set_counter(ui.get_counter() + 1);
    });

    // Let futures on Slint's main thread use the runtime's Tokio timers.
    let guard = runtime.enter();
    let _brightness = runtime.block_on(ui::bind_brightness_to_ui(&app_context, &ui));
    let _shutdown = ui::bind_shutdown_to_ui(&app_context, &ui);
    let _log_feed = ui::bind_logs_to_ui(&logs, &ui);
    let _ui_feed = ui::bind_obd2_to_ui(app_context.clone(), &ui);
    let _wifi_feed = ui::bind_wifi_to_ui(&app_context, &ui);
    let _sd_feed = ui::bind_sd_to_ui(&app_context, &ui);
    let _radio_feed = ui::bind_radio_to_ui(&app_context, &ui);
    let _sbc_feed = ui::bind_sbc_temperature_to_ui(&ui);

    // LinuxKMS draws the intact logo before dispatching this first callback.
    let window = ui.as_weak();
    let _reveal = slint::spawn_local(async move {
        board::show_framebuffer().await;
        if let Some(ui) = window.upgrade() {
            ui.set_reveal_dashboard(true);
        }
    })?;
    let result = ui.run();

    // Also drain Tokio if the event loop ended without a shutdown animation.
    app_context.shutdown.request(Action::Exit);
    drop(guard);
    runtime.block_on(app_context.shutdown.wait_for_guards());
    drop(runtime);
    if let Some(action) = app_context.shutdown.action() {
        board::finish(action)?;
    }
    result?;

    Ok(())
}
