use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use strum::IntoEnumIterator;
use tokio::sync::watch;
use tokio::time::Instant;
use types::{Pid, PidKind};

use crate::can::obd2::{Obd2Event, Obd2PidSets};
use crate::context::AppContext;
use crate::shutdown::Action;
use crate::{AppWindow, DebugCard, DebugField, LogEntry};

pub async fn bind_brightness_to_ui(ctx: &AppContext, ui: &AppWindow) -> slint::JoinHandle<()> {
    use crate::{board, brightness};

    let (initial, boot) = board::initial_brightness().await;
    ui.set_brightness(initial);

    // One writer serializes panel updates. A delayed fade write must never
    // overtake a slider adjustment.
    let (panel, mut levels) = watch::channel(initial);
    tokio::spawn(async move {
        while levels.changed().await.is_ok() {
            let value = *levels.borrow_and_update();
            board::write_brightness(value).await;
        }
    });
    let (slider, changes) = watch::channel(initial as u8);
    brightness::persist(ctx, changes.clone());
    let manual = panel.clone();
    ui.on_brightness_changed(move |value| {
        slider.send_replace(value.clamp(0, 255) as u8);
        manual.send_replace(value);
    });

    let sd = ctx.sd.clone();
    let shutdown = ctx.shutdown.token.clone();
    let window = ui.as_weak();
    slint::spawn_local(async move {
        if let Ok(dir) = sd.wait_for_mount().await {
            // A touch while the card was mounting takes precedence over the file.
            match brightness::load(dir).await {
                Ok(Some(value))
                    if !shutdown.is_cancelled() && !changes.has_changed().unwrap_or(true) =>
                {
                    let Some(ui) = window.upgrade() else { return };
                    ui.set_brightness(value.into());
                    if boot {
                        tokio::spawn(brightness::fade(
                            initial,
                            value.into(),
                            changes,
                            shutdown,
                            move |level| {
                                panel.send_replace(level);
                            },
                        ));
                    } else if initial != i32::from(value) {
                        panel.send_replace(value.into());
                    }
                }
                Ok(_) => {}
                Err(error) => warn!(%error, "Cannot read saved brightness"),
            }
        }
    })
    .expect("spawn on the Slint event loop")
}

pub fn bind_shutdown_to_ui(ctx: &AppContext, ui: &AppWindow) -> slint::JoinHandle<()> {
    let shutdown = ctx.shutdown.clone();
    ui.window().on_close_requested(move || {
        shutdown.request(Action::Exit);
        slint::CloseRequestResponse::KeepWindowShown
    });
    #[cfg(feature = "board-kms")]
    {
        let request = |action| {
            let shutdown = ctx.shutdown.clone();
            move || shutdown.request(action)
        };
        ui.on_restart_requested(request(Action::Restart));
        ui.on_reboot_requested(request(Action::Reboot));
        ui.on_shutdown_requested(request(Action::PowerOff));
    }
    let closed = Rc::new(tokio::sync::Notify::new());
    let signal = closed.clone();
    ui.on_shutdown_finished(move || signal.notify_one());

    let shutdown = ctx.shutdown.clone();
    let window = ui.as_weak();
    slint::spawn_local(async move {
        shutdown.token.cancelled().await;
        if let Some(ui) = window.upgrade() {
            ui.set_shutting_down(true);
        }
        closed.notified().await;
        // Keep pumping Slint while guarded futures on either executor finish.
        shutdown.wait_for_guards().await;
        let _ = slint::quit_event_loop();
    })
    .expect("spawn on the Slint event loop")
}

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
            .copied()
            .map(empty_card)
            .collect::<Vec<_>>(),
    ));
    ui.set_debug_cards(ModelRc::from(Rc::clone(&debug_model)));

    let selection_model = Rc::clone(&debug_model);
    let selection_context = app_context.clone();
    let selection_kinds = Rc::clone(&debug_kinds);
    ui.on_debug_selection_changed(move |index| {
        if index < 0 {
            let _ = selection_context
                .obd2_pids_events
                .send(Obd2Event::SelectSet(Obd2PidSets::IgnitionOn));
        } else if let Some(&kind) = selection_kinds.get(index as usize) {
            selection_model.set_row_data(index as usize, empty_card(kind));
            selection_context.select_obd2_debug_pid(kind);
        }
    });

    let weak = ui.as_weak();
    let mut refreshed = app_context.subscribe_to_obd2_refreshes();
    // Apply the current PID snapshot before waiting for the next refresh.
    refreshed.mark_changed();
    slint::spawn_local(async move {
        let mut present = Vec::with_capacity(debug_kinds.len());
        while refreshed.changed().await.is_ok() {
            let Some(ui) = weak.upgrade() else {
                break; // the window was destroyed
            };
            if ui.get_debug_menu_open() {
                let latest = app_context.obd2_pid_debug.lock().await;
                let index = ui.get_debug_index() as usize;
                if let Some(&kind) = debug_kinds.get(index) {
                    debug_model.set_row_data(index, current_card(kind, latest.as_ref()));
                }
            }

            let mut state = UiState::default();
            present.clear();
            for pid in app_context.obd2_pids.iter() {
                present.push(PidKind::from(&*pid));
                apply(&ui, &pid, &mut state);
            }
            let available = ui.global::<crate::PidAvailable>();
            let has = |kind| present.contains(&kind);
            available.set_battery(has(PidKind::BmsPid));
            available.set_coolant(has(PidKind::IceTemperaturePid));
            available.set_fuel(has(PidKind::IceFuelRatePid));
            available.set_speed(has(PidKind::VehicleSpeedPid));
            available.set_ac(has(PidKind::AcPid));
            available.set_transaxle(has(PidKind::TransaxlePid));
            available.set_auxiliary(has(PidKind::Icu1Smk));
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

fn empty_card(kind: PidKind) -> DebugCard {
    DebugCard {
        name: format!("{kind:?}").into(),
        ..DebugCard::default()
    }
}

fn current_card(kind: PidKind, latest: Option<&(Pid, Vec<Vec<u8>>)>) -> DebugCard {
    match latest {
        Some((pid, frames)) if PidKind::from(pid) == kind => debug_card(pid, frames),
        _ => empty_card(kind),
    }
}

#[tokio::test]
async fn failed_pid_clears_fields_and_raw_frames_until_recovery() {
    use types::{PidError, VehicleSpeedPid};
    let (context, _handles) = AppContext::new();
    let mut updates = context.obd2_pid_updates.subscribe();
    let speed = Pid::VehicleSpeedPid(VehicleSpeedPid { vehicle_speed: 42 });
    let kind = PidKind::VehicleSpeedPid;
    context
        .update_obd2_pid(Ok(speed.clone()), Some(vec![vec![0x2a]]))
        .await;
    assert_eq!(updates.try_recv().unwrap(), Ok(speed.clone()));
    let card = current_card(kind, context.obd2_pid_debug.lock().await.as_ref());
    assert_eq!(card.fields_a.row_count(), 1);
    assert_eq!(card.raw_frames_a, "2A");

    context
        .update_obd2_pid(Err(PidError::VehicleSpeedPid), Some(vec![vec![0xff]]))
        .await;
    assert_eq!(updates.try_recv().unwrap(), Err(PidError::VehicleSpeedPid));
    assert!(!context.obd2_pids.contains(&speed));
    assert!(context.obd2_pid_debug.lock().await.is_none());
    let card = current_card(kind, None);
    assert_eq!(card.name, "VehicleSpeedPid");
    assert_eq!(card.fields_a.row_count(), 0);
    assert!(card.raw_frames_a.is_empty());

    context
        .update_obd2_pid(Ok(speed.clone()), Some(vec![vec![0x01]]))
        .await;
    assert!(context.obd2_pids.contains(&speed));
    let card = current_card(kind, context.obd2_pid_debug.lock().await.as_ref());
    assert_eq!(card.raw_frames_a, "01");
}

#[tokio::test]
async fn normal_polling_only_clears_matching_debug_data() {
    use types::PidError;
    let (context, _handles) = AppContext::new();
    let battery = Pid::BmsPid(Default::default());
    let speed = Pid::VehicleSpeedPid(Default::default());
    context.update_obd2_pid(Ok(battery.clone()), None).await;
    assert!(context.obd2_pid_debug.lock().await.is_none());
    context
        .update_obd2_pid(Ok(speed.clone()), Some(vec![vec![42]]))
        .await;
    context.update_obd2_pid(Err(PidError::BmsPid), None).await;
    assert!(!context.obd2_pids.contains(&battery));
    assert!(context.obd2_pids.contains(&speed));
    assert!(context.obd2_pid_debug.lock().await.is_some());
    context
        .update_obd2_pid(Err(PidError::VehicleSpeedPid), None)
        .await;
    assert!(context.obd2_pid_debug.lock().await.is_none());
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

// Match the old dashboard's max–min spread, expressed in millivolts.
fn cell_spread_mv(min_v: f32, max_v: f32) -> i32 {
    ((max_v - min_v).abs() * 1000.0).round() as i32
}

#[test]
fn cell_spread_preserves_millivolts() {
    assert_eq!(cell_spread_mv(3.80, 3.82), 20);
    assert_eq!(cell_spread_mv(3.82, 3.82), 0);
    assert_eq!(cell_spread_mv(3.68, 3.80), 120);
}

/// Projects one PID's fields onto the window properties.
fn apply(ui: &AppWindow, pid: &Pid, state: &mut UiState) {
    match pid {
        Pid::BmsPid(b) => {
            ui.set_rpm(b.motor_electric_rpm.round() as i32);
            ui.set_state_of_charge(b.hv_soc);
            ui.set_pack_voltage(b.hv_dc_voltage);
            ui.set_average_cell_voltage((b.hv_min_cell_voltage + b.hv_max_cell_voltage) / 2.0);
            ui.set_cell_spread_mv(cell_spread_mv(b.hv_min_cell_voltage, b.hv_max_cell_voltage));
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

pub fn bind_logs_to_ui(logs: &crate::logging::LogBuffer, ui: &AppWindow) -> slint::JoinHandle<()> {
    let view = ui.global::<crate::Logs>();
    let rows = Rc::new(VecModel::default());
    view.set_entries(rows.clone().into());
    let (set_live, live) = watch::channel(false);
    view.on_live_changed(move |active| {
        set_live.send_replace(active);
    });
    slint::spawn_local(feed_logs(logs.subscribe(), live, rows))
        .expect("spawn on the Slint event loop")
}

async fn feed_logs(
    mut updates: watch::Receiver<VecDeque<LogEntry>>,
    mut live: watch::Receiver<bool>,
    rows: Rc<VecModel<LogEntry>>,
) {
    const FRAME_INTERVAL: Duration = Duration::from_millis(40); // 25 fps
    let mut next_frame = Instant::now();
    while updates.changed().await.is_ok() {
        if Instant::now() < next_frame {
            tokio::time::sleep_until(next_frame).await;
        }
        if live.wait_for(|&active| active).await.is_err() {
            break;
        }
        // Consume the whole burst, releasing the watch lock before notifying Slint.
        let entries = updates
            .borrow_and_update()
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        rows.set_vec(entries);
        next_frame = Instant::now() + FRAME_INTERVAL;
    }
}

#[tokio::test(start_paused = true)]
async fn live_logs_coalesce_bursts_and_catch_up_after_scrolling() {
    use tokio::task::{LocalSet, yield_now};
    use tokio::time::advance;
    use tracing_subscriber::layer::SubscriberExt;

    let logs = crate::logging::LogBuffer::new();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(logs.clone()));
    let rows = Rc::new(VecModel::default());
    let (active, live) = watch::channel(true);
    let tasks = LocalSet::new();
    tasks.spawn_local(feed_logs(logs.subscribe(), live, rows.clone()));
    tasks
        .run_until(async {
            info!("first");
            yield_now().await;
            assert_eq!(rows.row_count(), 1);

            info!("second");
            info!("third");
            advance(Duration::from_millis(39)).await;
            assert_eq!(rows.row_count(), 1);
            advance(Duration::from_millis(1)).await;
            yield_now().await;
            assert_eq!(rows.row_count(), 3);
            assert_eq!(rows.row_data(0).unwrap().message, "third");

            active.send_replace(false);
            info!("while paused");
            advance(Duration::from_secs(1)).await;
            assert_eq!(rows.row_count(), 3);
            active.send_replace(true);
            yield_now().await;
            assert_eq!(rows.row_data(0).unwrap().message, "while paused");
        })
        .await;
}

// Signal carries the magnitude of a negative LTE RSRP reading.
fn signal_strength(dbm: Option<u16>) -> i32 {
    match dbm {
        Some(0..=85) => 5,
        Some(86..=95) => 4,
        Some(96..=105) => 3,
        Some(106..=115) => 2,
        Some(_) => 1,
        None => 0,
    }
}

#[test]
fn stronger_lte_signals_light_more_bars() {
    let readings = [None, Some(120), Some(115), Some(105), Some(95), Some(85)];
    assert_eq!(readings.map(signal_strength), [0, 1, 2, 3, 4, 5]);
}

pub fn bind_sd_to_ui(ctx: &AppContext, ui: &AppWindow) -> slint::JoinHandle<()> {
    use crate::{Storage, sd::SdEvent};

    let weak = ui.as_weak();
    let view = ui.global::<Storage>();
    let events = ctx.sd_events.clone();
    view.on_refresh(move || {
        let _ = events.send(SdEvent::Refresh);
    });
    let events = ctx.sd_events.clone();
    let disk = Rc::new(std::cell::Cell::new(None));
    let selected = disk.clone();
    view.on_format_card(move || {
        if let Some(id) = selected.take() {
            let _ = events.send(SdEvent::Format(id));
        }
    });

    let mut updates = ctx.sd_updates.subscribe();
    slint::spawn_local(async move {
        loop {
            {
                let Some(ui) = weak.upgrade() else { break };
                let view = ui.global::<Storage>();
                let snapshot = updates.borrow_and_update();
                let info = &snapshot.details;
                disk.set(if snapshot.busy { None } else { info.disk });
                view.set_can_format(disk.get().is_some());
                view.set_state(snapshot.state);
                view.set_busy(snapshot.busy);
                view.set_formatting(snapshot.formatting);
                view.set_message(snapshot.message.as_str().into());
                view.set_slot(info.slot.as_str().into());
                view.set_flashed(info.flashed.as_str().into());
                if let Some(usage) = &info.usage {
                    view.set_used(usage.used.as_str().into());
                    view.set_free(usage.free.as_str().into());
                    view.set_total(usage.total.as_str().into());
                    view.set_fraction(usage.fraction);
                } else {
                    view.set_total("".into());
                }
            }
            if updates.changed().await.is_err() {
                break;
            }
        }
    })
    .expect("spawn on the Slint event loop")
}

pub fn bind_sbc_temperature_to_ui(ui: &AppWindow) -> slint::JoinHandle<()> {
    let weak = ui.as_weak();
    slint::spawn_local(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let temperature = crate::board::sbc_temperature().await;
            let Some(ui) = weak.upgrade() else { break };
            let sbc = ui.global::<crate::SbcStatus>();
            sbc.set_available(temperature.is_some());
            if let Some(value) = temperature {
                sbc.set_temperature(value);
            }
        }
    })
    .expect("spawn on the Slint event loop")
}

pub fn bind_radio_to_ui(ctx: &AppContext, ui: &AppWindow) -> slint::JoinHandle<()> {
    let weak = ui.as_weak();
    let mut tx = ctx.radio_tx.subscribe();
    let mut rx = ctx.radio_rx.subscribe();
    let mut gps = ctx.gps_active.subscribe();
    let mut signal = ctx.modem_signal.subscribe();
    let mut battery = ctx.modem_battery.subscribe();
    slint::spawn_local(async move {
        loop {
            // Apply current values before waiting, including activity during startup.
            if let Some(ui) = weak.upgrade() {
                ui.set_radio_tx(*tx.borrow_and_update());
                ui.set_radio_rx(*rx.borrow_and_update());
                ui.set_gps_active(*gps.borrow_and_update());
                let modem = ui.global::<crate::ModemStatus>();
                modem.set_strength(signal_strength(*signal.borrow_and_update()));
                let reading = *battery.borrow_and_update();
                modem.set_battery_percent(reading.map_or(-1, |b| i32::from(b.soc.min(100))));
                modem.set_charging(reading.is_some_and(|b| b.charging));
                modem.set_low_voltage(reading.is_some_and(|b| b.low_voltage));
            } else {
                break;
            }
            let changed = tokio::select! {
                result = tx.changed() => result,
                result = rx.changed() => result,
                result = gps.changed() => result,
                result = signal.changed() => result,
                result = battery.changed() => result,
            };
            if changed.is_err() {
                break;
            }
        }
    })
    .expect("spawn on the Slint event loop")
}

pub fn bind_wifi_to_ui(ctx: &AppContext, ui: &AppWindow) -> slint::JoinHandle<()> {
    use crate::wifi::{Link, WifiEvent};
    use crate::{Network, Wifi};

    let wifi = ui.global::<Wifi>();
    let tx = ctx.wifi_events.clone();
    wifi.on_menu(move |open| {
        let _ = tx.send(WifiEvent::Menu(open));
    });
    let tx = ctx.wifi_events.clone();
    wifi.on_scan(move || {
        let _ = tx.send(WifiEvent::Scan);
    });
    let tx = ctx.wifi_events.clone();
    wifi.on_connect(move |name, chars| {
        let password = (chars.row_count() > 0)
            .then(|| chars.iter().map(|ch| ch.to_string()).collect::<String>());
        let _ = tx.send(WifiEvent::Connect {
            ssid: name.to_string(),
            password,
        });
    });
    let tx = ctx.wifi_events.clone();
    wifi.on_forget(move |name| {
        let _ = tx.send(WifiEvent::Forget(name.to_string()));
    });
    let tx = ctx.wifi_events.clone();
    wifi.on_auto_connect(move |name, enabled| {
        let _ = tx.send(WifiEvent::AutoConnect {
            ssid: name.to_string(),
            enabled,
        });
    });

    let weak = ui.as_weak();
    let mut updates = ctx.wifi_updates.subscribe();
    updates.mark_changed();
    slint::spawn_local(async move {
        while updates.changed().await.is_ok() {
            let Some(ui) = weak.upgrade() else { break };
            let wifi = ui.global::<Wifi>();
            let update = updates.borrow_and_update().clone();
            let (connected, connecting) = match &update.link {
                Link::Connected(ssid) => (ssid.as_str(), ""),
                Link::Connecting(ssid) => ("", ssid.as_str()),
                _ => ("", ""),
            };
            wifi.set_available(update.link != Link::Unavailable);
            wifi.set_connected(connected.into());
            wifi.set_connecting(connecting.into());
            wifi.set_ip_address(update.ip_address.as_deref().unwrap_or_default().into());
            wifi.set_scanning(update.scanning);
            wifi.set_error(update.error.unwrap_or_default().into());

            // A rescan can change the order while the keyboard is open.
            let previous = wifi.get_networks();
            let selected = usize::try_from(wifi.get_selected())
                .ok()
                .and_then(|i| previous.row_data(i));
            let rows: Vec<_> = update
                .networks
                .iter()
                .map(|n| Network {
                    name: n.ssid.as_str().into(),
                    saved: n.saved,
                    auto_connect: n.auto_connect,
                    open: n.open,
                    strength: match n.signal_dbm {
                        Some(-60..) => 3,
                        Some(-75..) => 2,
                        Some(_) => 1,
                        None => 0,
                    },
                })
                .collect();
            let active = rows.iter().position(|row| row.name == connected);
            wifi.set_strength(active.map_or(0, |i| rows[i].strength));
            if !previous.iter().eq(rows.iter().cloned()) {
                let index = selected
                    .and_then(|old| rows.iter().position(|row| row.name == old.name))
                    .or(active)
                    .or_else(|| (!rows.is_empty()).then_some(0));
                wifi.set_networks(ModelRc::new(VecModel::from(rows)));
                wifi.set_selected(index.map_or(-1, |i| i as i32));
            }
        }
    })
    .expect("spawn on the Slint event loop")
}
