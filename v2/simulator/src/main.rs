use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use eframe::egui;

mod config;
mod pids;
mod serial;
mod ui;

struct Simulator {
    pids: [Vec<pids::PidEntry>; 4],
    serial_status: String,
}

type SharedSimulator = Arc<Mutex<Simulator>>;

// The shared PID codecs use defmt on the firmware. The host logs via env_logger.
#[defmt::global_logger]
struct DiscardDefmt;

// SAFETY: The logger keeps no state and discards all output.
unsafe impl defmt::Logger for DiscardDefmt {
    fn acquire() {}
    unsafe fn flush() {}
    unsafe fn release() {}
    unsafe fn write(_bytes: &[u8]) {}
}

defmt::timestamp!("");

#[defmt::panic_handler]
fn defmt_panic() -> ! {
    panic!("Unexpected panic in the shared PID codec");
}

#[tokio::main]
async fn main() -> eframe::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let port = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("/dev/ttyUSB0"), PathBuf::from);
    let simulator = Arc::new(Mutex::new(Simulator {
        pids: pids::entries(),
        serial_status: format!("Opening {}", port.display()),
    }));

    eframe::run_native(
        "OBD2 Simulator",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1440.0, 820.0])
                .with_min_inner_size([680.0, 420.0]),
            ..Default::default()
        },
        Box::new(move |creation| {
            let worker_state = Arc::clone(&simulator);
            let context = creation.egui_ctx.clone();
            tokio::spawn(async move {
                if let Err(error) = serial::run(&port, &worker_state, &context).await {
                    let status = format!("{} · {error}", port.display());
                    log::error!("{status}");
                    worker_state.lock().unwrap().serial_status = status;
                    context.request_repaint();
                }
            });
            Ok(Box::new(ui::App::new(simulator)))
        }),
    )
}
