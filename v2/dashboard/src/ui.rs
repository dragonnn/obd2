use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use strum::IntoEnumIterator;
use types::{Pid, PidKind};

use crate::can::obd2::{Obd2Event, Obd2PidSets};
use crate::context::AppContext;
use crate::{AppWindow, DebugCard, DebugField};

/// Bridges the OBD2 PID store into the Slint UI.
///
/// A future runs on the Slint event loop and awaits the `watch` channel, so
/// every refresh notification from the OBD2 loop wakes it directly — no
/// polling. The wake from the tokio thread is marshalled back onto the event
/// loop by Slint's executor, which makes touching the UI legal.
///
/// The returned handle owns the future: keep it alive for as long as the UI
/// should stay fed.
pub fn bind_obd2_to_ui(app_context: AppContext, ui: &AppWindow) -> slint::JoinHandle<()> {
    let debug_kinds: Rc<[PidKind]> = Obd2PidSets::iter()
        .filter_map(|set| match set {
            Obd2PidSets::Debug(kind) => Some(kind),
            _ => None,
        })
        .collect();
    let debug_model = Rc::new(VecModel::from(
        debug_kinds
            .iter()
            .map(|kind| DebugCard {
                name: format!("{kind:?}").into(),
                ..DebugCard::default()
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_debug_cards(ModelRc::from(Rc::clone(&debug_model)));

    let selection_context = app_context.clone();
    let selection_kinds = Rc::clone(&debug_kinds);
    ui.on_debug_selection_changed(move |index| {
        if index < 0 {
            let _ = selection_context
                .obd2_pids_events
                .send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOn));
        } else if let Some(&kind) = selection_kinds.get(index as usize) {
            selection_context.select_obd2_debug_pid(kind);
        }
    });

    let weak = ui.as_weak();
    // Own the receiver so `changed()` tracks the seen version across rounds.
    let mut refreshed = app_context.obd2_pids_refreshed.clone();
    slint::spawn_local(async move {
        let mut state = UiState::default();
        loop {
            if refreshed.changed().await.is_err() {
                break; // the OBD2 loop is gone; nothing more will arrive
            }
            let Some(ui) = weak.upgrade() else {
                break; // the window was destroyed
            };
            if ui.get_debug_menu_open() {
                let latest = app_context.obd2_pid_debug.lock().await;
                let index = ui.get_debug_index() as usize;
                if ui.get_debug_menu_open()
                    && let Some((pid, frames)) = latest.as_ref()
                    && debug_kinds.get(index) == Some(&PidKind::from(pid))
                {
                    debug_model.set_row_data(index, debug_card(pid, frames));
                }
                continue;
            }

            for pid in app_context.obd2_pids.iter() {
                apply(&ui, &pid, &mut state);
            }
            // Values derived from several PIDs at once, like the old
            // dashboard: average fuel burn and the motor icons.
            ui.set_fuel_consumption(if state.vehicle_speed > 0.0 {
                state.fuel_rate / state.vehicle_speed * 100.0
            } else {
                0.0
            });
            ui.set_ice_on(state.fuel_rate > 0.0);
            // With the engine off the electric motor is always driving; with
            // it running, it only helps while the pack is discharging.
            ui.set_electric_on(if state.fuel_rate == 0.0 {
                true
            } else {
                state.hv_battery_current > 0.0
            });
        }
    })
    .expect("spawn on the Slint event loop")
}

/// Latest values that several UI properties are derived from together.
#[derive(Default)]
struct UiState {
    fuel_rate: f32,
    vehicle_speed: f32,
    hv_battery_current: f32,
}

/// One card for one PID. Field names and values come from the `DebugFields`
/// derive, so new PID fields show up here without any mapping code. The
/// fields are split into thirds across the card's three columns.
fn debug_card(pid: &Pid, frames: &[Vec<u8>]) -> DebugCard {
    let fields: Vec<DebugField> = pid
        .debug_fields()
        .into_iter()
        .map(|(name, value)| DebugField {
            name: name.into(),
            value: value.into(),
        })
        .collect();
    let per_column = fields.len().div_ceil(3);
    let column = |range: std::ops::Range<usize>| {
        ModelRc::new(VecModel::from(
            fields
                .get(range)
                .map(<[DebugField]>::to_vec)
                .unwrap_or_default(),
        ))
    };
    let raw_column = |offset| {
        frames
            .iter()
            .skip(offset)
            .step_by(3)
            .map(|frame| {
                frame
                    .iter()
                    .map(|byte| format!("{byte:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    };

    DebugCard {
        name: pid.debug_name().into(),
        raw_frames_a: raw_column(0),
        raw_frames_b: raw_column(1),
        raw_frames_c: raw_column(2),
        fields_a: column(0..per_column),
        fields_b: column(per_column..per_column * 2),
        fields_c: column(per_column * 2..fields.len()),
    }
}

/// Projects one PID's fields onto the window properties.
fn apply(ui: &AppWindow, pid: &Pid, state: &mut UiState) {
    match pid {
        Pid::BmsPid(b) => {
            ui.set_state_of_charge(b.hv_soc);
            ui.set_pack_voltage(b.hv_dc_voltage);
            ui.set_average_cell_voltage((b.hv_min_cell_voltage + b.hv_max_cell_voltage) / 2.0);
            ui.set_cell_voltage_deviation(b.hv_cell_voltage_deviation);
            ui.set_minimum_temperature(b.hv_min_temp);
            ui.set_maximum_temperature(b.hv_max_temp);
            // Positive current discharges, matching EnergyFlow's arrows.
            ui.set_battery_power_kw(b.hv_dc_voltage * b.hv_battery_current / 1000.0);
            state.hv_battery_current = b.hv_battery_current;
        }
        Pid::IceTemperaturePid(t) => ui.set_coolant_temperature(t.temperature),
        Pid::IceFuelRatePid(f) => state.fuel_rate = f.fuel_rate,
        Pid::VehicleSpeedPid(v) => {
            ui.set_speed_kmh(v.vehicle_speed as f32);
            state.vehicle_speed = v.vehicle_speed as f32;
        }
        Pid::AcPid(a) => {
            ui.set_humidity(a.humidity as f32);
            ui.set_ac_compressor_temperature(a.evaporator_temp);
            ui.set_ac_compressor_running(a.compressor_on);
        }
        Pid::TransaxlePid(t) => {
            ui.set_gear(t.gear.number());
            ui.set_gear_mode(t.gear.mode_str().into());
            ui.set_clutch_temperature((t.clutch1_temp + t.clutch2_temp) / 2.0);
            ui.set_clutch_temperature_deviation((t.clutch1_temp - t.clutch2_temp).abs() / 2.0);
        }
        Pid::Icu1Smk(s) => ui.set_auxiliary_voltage(s.aux_battery_voltage_power_load),
        Pid::HybridDcDcPid(_)
        | Pid::IcuPid(_)
        | Pid::Icu2Pid(_)
        | Pid::Icu3Pid(_)
        | Pid::IceEnginePid(_)
        | Pid::OnBoardChargerPid(_) => {}
    }
}
