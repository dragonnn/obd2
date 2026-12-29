//! One statechart owns the station, saved profiles and DHCP lease. Slint sends
//! commands by SSID and observes the latest snapshot on the event loop.
use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use hsmc::statechart;
use tokio::sync::broadcast;
use tokio::time::timeout;
use wifi_ctrl::sta::{self, Broadcast, ScanResults};

use crate::prelude::*;

mod board;
mod profiles;
mod supplicant;
use profiles::{Profile, Profiles};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Scan = Pin<Box<dyn Future<Output = Option<ScanResults>> + Send + Sync>>;

const RETRY: Duration = Duration::from_secs(5);
const SCAN_INTERVAL: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Link {
    #[default]
    Unavailable,
    Disconnected,
    Connecting(String),
    Connected(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub ssid: String,
    pub signal_dbm: Option<isize>,
    pub saved: bool,
    pub auto_connect: bool,
    pub open: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WifiSnapshot {
    pub link: Link,
    pub signal_dbm: Option<isize>,
    pub ip_address: Option<String>,
    pub scanning: bool,
    pub networks: Vec<Network>,
    pub error: Option<&'static str>,
}

#[derive(Clone)]
pub enum WifiEvent {
    Menu(bool),
    Scan,
    Connect {
        ssid: String,
        password: Option<String>,
    },
    Forget(String),
    AutoConnect {
        ssid: String,
        enabled: bool,
    },
    Scanned(Option<ScanResults>),
    Refresh,
    Selected,
    Linked,
    Lost,
    Rejected,
    Missing,
    Fault,
}

pub struct WifiContext {
    client: sta::RequestClient,
    notifications: sta::BroadcastReceiver,
    app: AppContext,
    snapshot: WifiSnapshot,
    path: PathBuf,
    profiles: Profiles,
    ids: HashMap<String, usize>,
    pending: Option<Profile>,
    visible: bool,
    scan: Option<Scan>,
    nearby: ScanResults,
    dhcp: Option<board::Dhcp>,
}

statechart! {
    WifiState {
        context: WifiContext;
        events: WifiEvent;
        default(Monitoring);
        terminate(Fault);

        state Monitoring {
            default(Starting);
            during: next_notification(notifications, scan);
            on(Menu(open: bool)) => menu;
            on(Scan) => scan_now;
            on(every SCAN_INTERVAL) => scan_now;
            on(Scanned(results: Option<ScanResults>)) => scanned;
            on(Connect { ssid: String, password: Option<String> }) => connect;
            on(Forget(ssid: String)) => forget;
            on(AutoConnect { ssid: String, enabled: bool }) => auto_connect;
            on(Refresh) => refresh;
            on(Selected) => Connecting;
            on(Linked) => Connected;
            on(Lost) => Disconnected;

            state Starting {
                entry: probe;
            }
            state Disconnected {
                entry: on_enter;
                on(every Duration::from_secs(3)) => poll;
            }
            state Connecting {
                entry: on_enter;
                on(every Duration::from_secs(1)) => poll;
                on(Rejected) => wrong_password, Disconnected;
                on(Missing) => network_missing, Disconnected;
                on(after CONNECT_TIMEOUT) => timed_out, Disconnected;
            }
            state Connected {
                entry: on_enter;
                exit: on_exit;
                on(every Duration::from_secs(5)) => poll;
            }
        }
    }
}

// HSMC cancels and re-polls during activities on each dispatch. Keep the
// in-flight scan in the context so a status event never restarts it.
async fn next_notification(rx: &mut sta::BroadcastReceiver, scan: &mut Option<Scan>) -> WifiEvent {
    loop {
        tokio::select! {
            result = async { scan.as_mut().unwrap().await }, if scan.is_some() => {
                *scan = None;
                return WifiEvent::Scanned(result);
            }
            event = rx.recv() => return match event {
                Ok(Broadcast::WrongPsk) => WifiEvent::Rejected,
                Ok(Broadcast::NetworkNotFound) => WifiEvent::Missing,
                Ok(Broadcast::Ready | Broadcast::Unknown(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => WifiEvent::Fault,
                _ => WifiEvent::Refresh,
            }
        }
    }
}

impl WifiContext {
    fn publish(&mut self) {
        self.snapshot.networks = self.networks();
        self.snapshot.scanning = self.scan.is_some();
        self.app.wifi_updates.send_if_modified(|previous| {
            if *previous == self.snapshot {
                return false;
            }
            previous.clone_from(&self.snapshot);
            true
        });
    }

    fn begin_scan(&mut self) {
        if !self.visible || self.scan.is_some() || self.pending.is_some() {
            return;
        }
        let client = self.client.clone();
        self.scan = Some(Box::pin(async move {
            timeout(Duration::from_secs(10), client.get_scan())
                .await
                .ok()?
                .ok()
        }));
        self.publish();
    }

    async fn save(&mut self, next: Profiles) -> bool {
        // A shutdown or remount can cancel the station while a write is in flight.
        let Some(guard) = self.app.shutdown_guard() else {
            return false;
        };
        let path = self.path.clone();
        let write = tokio::spawn(async move {
            let _guard = guard;
            next.save(&path).await.map(|()| next)
        });
        let result = write.await.map_err(std::io::Error::other).and_then(|r| r);
        match result {
            Ok(profiles) => {
                self.profiles = profiles;
                self.snapshot.error = None;
                true
            }
            Err(error) => {
                warn!(%error, "Cannot save Wi-Fi settings");
                self.snapshot.error = Some("Save failed");
                self.publish();
                false
            }
        }
    }
}

impl WifiStateMonitoringActions for WifiStateActionContext<'_> {
    async fn menu(&mut self, open: bool) {
        self.visible = open;
        self.begin_scan();
    }

    async fn scan_now(&mut self) {
        self.begin_scan();
    }

    async fn scanned(&mut self, results: Option<ScanResults>) {
        if let Some(results) = results {
            self.nearby = results;
            if self.snapshot.error == Some("Scan failed") {
                self.snapshot.error = None;
            }
        } else {
            self.snapshot.error = Some("Scan failed");
        }
        self.publish();
    }

    async fn connect(&mut self, ssid: String, password: Option<String>) {
        if self.pending.is_some()
            || matches!(&self.snapshot.link, Link::Connected(name) if name == &ssid)
        {
            return;
        }
        let profile = self.profiles.get(&ssid).cloned().unwrap_or(Profile {
            ssid,
            password,
            auto_connect: true,
        });
        if !profile.valid() {
            self.snapshot.error = Some("Invalid password");
            self.publish();
        } else if let Err(error) = self.select(&profile).await {
            warn!(%error, "Could not select Wi-Fi network");
            self.snapshot.error = Some("Connect failed");
            self.publish();
        } else {
            self.pending = Some(profile);
            self.emit_or_panic(WifiEvent::Selected);
        }
    }

    async fn forget(&mut self, ssid: String) {
        if self.pending.is_some() {
            return;
        }
        let mut next = self.profiles.clone();
        next.networks.retain(|p| p.ssid != ssid);
        if self.save(next).await {
            if let Some(id) = self.ids.remove(&ssid)
                && self.client.remove_network(id).await.is_err()
            {
                self.emit_or_panic(WifiEvent::Fault);
            }
            self.publish();
            self.emit_or_panic(WifiEvent::Refresh);
        }
    }

    async fn auto_connect(&mut self, ssid: String, enabled: bool) {
        if self.pending.is_some() {
            return;
        }
        let mut next = self.profiles.clone();
        if let Some(p) = next.networks.iter_mut().find(|p| p.ssid == ssid) {
            p.auto_connect = enabled;
            if self.save(next).await {
                self.apply_policy().await;
            }
        }
    }

    async fn refresh(&mut self) {
        match self.poll_status().await {
            Ok(Some(event)) => self.emit_or_panic(event),
            Ok(None) => self.publish(),
            Err(error) => {
                warn!(%error, "Wi-Fi status failed");
                self.emit_or_panic(WifiEvent::Fault);
            }
        }
    }
}

impl WifiStateActionContext<'_> {
    async fn apply_policy(&mut self) {
        if let Err(error) = self.restore_auto_connect().await {
            warn!(%error, "Failed to restore Wi-Fi profiles");
            self.emit_or_panic(WifiEvent::Fault);
        }
        self.publish();
    }
}

impl WifiStateStartingActions for WifiStateActionContext<'_> {
    async fn probe(&mut self) {
        self.emit_or_panic(WifiEvent::Refresh);
        self.begin_scan();
    }
}

impl WifiStateDisconnectedActions for WifiStateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.snapshot.link = Link::Disconnected;
        if let Some(profile) = self.pending.take()
            && self.profiles.get(&profile.ssid).is_none()
            && let Some(id) = self.ids.remove(&profile.ssid)
            && self.client.remove_network(id).await.is_err()
        {
            self.emit_or_panic(WifiEvent::Fault);
            return;
        }
        self.apply_policy().await;
        self.begin_scan();
    }

    async fn poll(&mut self) {
        self.emit_or_panic(WifiEvent::Refresh);
    }
}

impl WifiStateConnectingActions for WifiStateActionContext<'_> {
    async fn on_enter(&mut self) {
        self.snapshot.link = Link::Connecting(self.pending.as_ref().unwrap().ssid.clone());
        self.snapshot.error = None;
        self.publish();
    }
    async fn poll(&mut self) {
        self.emit_or_panic(WifiEvent::Refresh);
    }
    async fn wrong_password(&mut self) {
        self.snapshot.error = Some("Wrong password");
    }
    async fn network_missing(&mut self) {
        self.snapshot.error = Some("Out of range");
    }
    async fn timed_out(&mut self) {
        self.snapshot.error = Some("Connect timeout");
    }
}

impl WifiStateConnectedActions for WifiStateActionContext<'_> {
    async fn on_enter(&mut self) {
        if let Some(profile) = self.pending.take()
            && self.profiles.get(&profile.ssid).is_none()
        {
            let mut next = self.profiles.clone();
            next.networks.push(profile.clone());
            if !self.save(next).await {
                // Keep the working connection manageable for this session.
                // A later successful settings write persists the profile.
                self.profiles.networks.push(profile);
            }
        }
        self.ensure_dhcp();
        self.apply_policy().await;
    }
    async fn poll(&mut self) {
        self.ensure_dhcp();
        self.emit_or_panic(WifiEvent::Refresh);
    }
    async fn on_exit(&mut self) {
        self.snapshot.ip_address = None;
        self.snapshot.signal_dbm = None;
        if let Some(dhcp) = &mut self.dhcp
            && let Err(error) = dhcp.stop().await
        {
            warn!(%error, "Stopping Wi-Fi DHCP failed");
        }
    }
}

fn profile_path(mount: crate::sd::MountResult) -> PathBuf {
    match mount {
        Ok(root) => root.join("wifi.json"),
        Err(_) => "/run/obd2-wifi.json".into(),
    }
}

pub async fn start(ctx: AppContext, mut requests: mpsc::UnboundedReceiver<WifiEvent>) {
    if !cfg!(feature = "board-kms") {
        return;
    }
    let mut visible = false;
    loop {
        // Load drivers concurrently with the SD probe. A missing file means
        // "no saved networks", so only read it after the probe finishes.
        if let Err(error) = board::start_supplicant().await {
            warn!(%error, "Could not start Wi-Fi");
            ctx.wifi_updates.send_replace(WifiSnapshot {
                error: Some("Wi-Fi unavailable"),
                ..Default::default()
            });
            tokio::time::sleep(RETRY).await;
            continue;
        }
        let mount = ctx.sd.wait_for_mount().await;
        let changed = ctx.sd.mount_changed();
        let path = profile_path(mount);
        let reason = match Profiles::load(&path).await {
            Ok(profiles) => {
                let service = serve(
                    board::SOCKET,
                    path,
                    profiles,
                    ctx.clone(),
                    &mut requests,
                    &mut visible,
                    Some(board::Dhcp::default()),
                );
                tokio::select! {
                    Ok(()) = changed => continue,
                    result = service => if let Err(error) = result {
                        warn!(%error, "Wi-Fi service stopped");
                    }
                }
                "Wi-Fi unavailable"
            }
            Err(error) => {
                warn!(%error, "Cannot read Wi-Fi profiles");
                "Check wifi.json"
            }
        };
        ctx.wifi_updates.send_replace(WifiSnapshot {
            error: Some(reason),
            ..Default::default()
        });
        tokio::time::sleep(RETRY).await;
    }
}

async fn serve(
    socket: &str,
    path: PathBuf,
    profiles: Profiles,
    app: AppContext,
    requests: &mut mpsc::UnboundedReceiver<WifiEvent>,
    visible: &mut bool,
    dhcp: Option<board::Dhcp>,
) -> Result<()> {
    let mut setup = sta::WifiSetup::new();
    setup.set_socket_path(socket);
    let mut ctx = WifiContext {
        client: setup.get_request_client(),
        notifications: setup.get_broadcast_receiver(),
        app,
        path,
        profiles,
        dhcp,
        visible: *visible,
        ids: HashMap::new(),
        snapshot: WifiSnapshot::default(),
        nearby: Default::default(),
        pending: None,
        scan: None,
    };
    let mut station = setup.complete();
    let run = async {
        timeout(Duration::from_secs(10), ctx.initialize()).await??;
        let mut machine = WifiState::new(ctx);
        let sender = machine.sender();
        let run = machine.run();
        tokio::pin!(run);
        loop {
            tokio::select! {
                result = &mut run => return Ok(result?),
                request = requests.recv() => {
                    let Some(request) = request else { return Ok(()); };
                    if let WifiEvent::Menu(open) = request { *visible = open; }
                    sender.send(request)?;
                }
            }
        }
    };
    tokio::select! {
        result = station.run() => Ok(result?),
        result = run => result,
    }
}

#[cfg(test)]
mod tests;
