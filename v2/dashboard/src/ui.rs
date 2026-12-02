use slint::ComponentHandle;
use types::Pid;

use crate::context::AppContext;
use crate::AppWindow;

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
    let weak = ui.as_weak();
    // Own the receiver so `changed()` tracks the seen version across rounds.
    let mut refreshed = (*app_context.obd2_pids_refreshed).clone();
    let pids = app_context.obd2_pids;

    slint::spawn_local(async move {
        loop {
            if refreshed.changed().await.is_err() {
                break; // the OBD2 loop is gone; nothing more will arrive
            }
            let Some(ui) = weak.upgrade() else {
                break; // the window was destroyed
            };
            for pid in pids.iter() {
                apply(&ui, &pid);
            }
        }
    })
    .expect("spawn on the Slint event loop")
}

/// Projects one PID's fields onto the window properties.
fn apply(ui: &AppWindow, pid: &Pid) {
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
            ui.set_electric_on(b.motor_electric_rpm != 0.0);
        }
        Pid::IceTemperaturePid(t) => ui.set_coolant_temperature(t.temperature),
        Pid::IceFuelRatePid(f) => {
            ui.set_fuel_consumption(f.fuel_rate);
            ui.set_ice_on(f.fuel_rate > 0.0);
        }
        Pid::VehicleSpeedPid(v) => ui.set_speed_kmh(v.vehicle_speed as f32),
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
