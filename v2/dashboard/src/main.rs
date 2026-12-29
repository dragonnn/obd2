#[macro_use]
extern crate tracing;

use std::error::Error;
use std::thread;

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

    // Keep the runtime alive for the whole UI session; dropping it aborts RPC.
    let runtime = runtime::start(app_context.clone(), handles)?;

    board::install_platform()?;
    let ui = AppWindow::new()?;
    ui.set_brightness(board::read_brightness());

    // SIGTERM does not unwind Rust stack frames. Ask Slint's event loop to
    // quit instead, so the KMS/framebuffer backend is dropped normally and
    // releases the display for the next application.
    let mut signals = Signals::new([SIGINT, SIGQUIT, SIGTERM])?;
    thread::spawn(move || {
        if signals.forever().next().is_some() {
            let _ = slint::invoke_from_event_loop(|| {
                let _ = slint::quit_event_loop();
            });
        }
    });

    let ui_handle = ui.as_weak();
    ui.on_request_increase_value(move || {
        let ui = ui_handle.unwrap();
        ui.set_counter(ui.get_counter() + 1);
    });

    ui.on_restart_requested(|| {
        board::spawn_system_action(
            "application restart",
            "/etc/init.d/S15obd2-dashboard",
            &["restart"],
        );
    });
    ui.on_reboot_requested(|| {
        board::spawn_system_action("system reboot", "/sbin/reboot", &["-f"]);
    });
    ui.on_shutdown_requested(|| {
        board::spawn_system_action("system shutdown", "/sbin/poweroff", &[]);
    });
    ui.on_brightness_changed(board::write_brightness);

    // Let futures on Slint's main thread use the runtime's Tokio timers.
    let _guard = runtime.enter();
    let _log_feed = ui::bind_logs_to_ui(&logs, &ui);
    let _ui_feed = ui::bind_obd2_to_ui(app_context.clone(), &ui);
    let _wifi_feed = ui::bind_wifi_to_ui(&app_context, &ui);
    let _sd_feed = ui::bind_sd_to_ui(&app_context, &ui);
    let _radio_feed = ui::bind_radio_to_ui(&app_context, &ui);

    // Queue behind the first framebuffer pan so the handoff shows the intact logo.
    ui.as_weak()
        .upgrade_in_event_loop(|ui| ui.set_reveal_dashboard(true))?;
    ui.run()?;

    Ok(())
}
