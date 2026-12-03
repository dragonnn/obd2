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
mod ui;
mod wifi;

fn main() -> Result<(), Box<dyn Error>> {
    // Install the process-wide logger first so every thread, including Slint
    // and the plain threads below, is traced from the start.
    tracing::subscriber::set_global_default(logging::subscriber())?;

    let (
        app_context,
        context::AppContextHandles {
            obd2_pids_refreshed,
            obd2_pids_events,
        },
    ) = context::AppContext::new();

    // Keep the runtime alive for the whole UI session; dropping it aborts RPC.
    let _runtime = runtime::start(app_context.clone(), obd2_pids_refreshed, obd2_pids_events)?;

    board::configure_backend();
    board::touch_install();
    wifi::start_debug_wifi_in_background();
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

    // Keep the feed future alive until the end of the UI session.
    let _ui_feed = ui::bind_obd2_to_ui(app_context.clone(), &ui);

    ui.run()?;

    Ok(())
}
