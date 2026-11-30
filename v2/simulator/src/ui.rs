use std::time::Duration;

use eframe::egui;

use crate::{
    pids::{PidEntry, RequestTime},
    SharedSimulator,
};

const REQUEST_HIGHLIGHT_DURATION: Duration = Duration::from_secs(3);

pub struct App {
    simulator: SharedSimulator,
}

impl App {
    pub fn new(simulator: SharedSimulator) -> Self {
        Self { simulator }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut simulator = self.simulator.lock().unwrap();
        ui.ctx().request_repaint_after(Duration::from_secs(1));

        egui::Panel::bottom("serial_status").show(ui, |ui| {
            ui.label(&simulator.serial_status);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::both().show(ui, |ui| {
                ui.set_width(ui.available_width().max(1320.0));
                ui.columns(simulator.pids.len(), |columns| {
                    for (column, pids) in columns.iter_mut().zip(&mut simulator.pids) {
                        column.spacing_mut().item_spacing.y = 8.0;
                        for pid in pids {
                            show_pid(column, pid);
                        }
                    }
                });
            });
        });
    }
}

fn show_pid(ui: &mut egui::Ui, pid: &mut PidEntry) {
    ui.push_id(pid.name, |ui| {
        pid_frame(ui, pid.last_requested.as_ref()).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.heading(pid.name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.checkbox(&mut pid.enabled, "Respond");
                });
            });
            ui.horizontal(|ui| {
                ui.weak(last_request_label(pid.last_requested.as_ref()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.monospace(format!("{:#05X}  {:02X?}", pid.request_id, pid.request));
                });
            });
            ui.separator();
            pid.edit(ui);
        });
    });
}

fn pid_frame(ui: &egui::Ui, last_requested: Option<&RequestTime>) -> egui::Frame {
    let frame = egui::Frame::group(ui.style());
    let Some(last) = last_requested else {
        return frame;
    };
    let Some(remaining) = REQUEST_HIGHLIGHT_DURATION.checked_sub(last.instant.elapsed()) else {
        return frame;
    };

    ui.ctx()
        .request_repaint_after(Duration::from_millis(33).min(remaining));
    let intensity = remaining.as_secs_f32() / REQUEST_HIGHLIGHT_DURATION.as_secs_f32();
    let accent = if last.response_enabled {
        ui.visuals().hyperlink_color
    } else {
        ui.visuals().error_fg_color
    };
    let border = frame.stroke.color.lerp_to_gamma(accent, intensity);
    frame
        .fill(accent.gamma_multiply(0.22 * intensity))
        .stroke(egui::Stroke::new(frame.stroke.width, border))
}

fn last_request_label(last_requested: Option<&RequestTime>) -> String {
    match last_requested {
        Some(last) => format!(
            "{} · {}s ago",
            last.local.format("%H:%M"),
            last.instant.elapsed().as_secs()
        ),
        None => "Never requested".into(),
    }
}
