use super::*;
use std::os::unix::fs::PermissionsExt;
use tokio::fs;
use tokio::net::UnixDatagram;

#[test]
fn profiles_use_the_mount_path_or_fall_back_to_ram() {
    use crate::sd::MountError;
    use std::path::Path;

    assert_eq!(
        profile_path(Ok(Path::new("/mnt/sdcard"))),
        Path::new("/mnt/sdcard/wifi.json")
    );
    for error in [
        MountError::Missing,
        MountError::Failed(std::io::Error::other("mount failed").into()),
        MountError::WorkerStopped,
    ] {
        assert_eq!(profile_path(Err(error)), Path::new("/run/obd2-wifi.json"));
    }
}

#[tokio::test]
async fn profiles_round_trip_without_overwriting_bad_input() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wifi.json");
    assert!(Profiles::load(&path).await.unwrap().networks.is_empty());
    let json = r#"{"networks":[{"ssid":"Home Wi-Fi","password":"test key 1"},
        {"ssid":"Public","password":null,"auto_connect":false}]}"#;
    fs::write(&path, json).await.unwrap();
    let profiles = Profiles::load(&path).await.unwrap();
    assert!(profiles.get("Home Wi-Fi").unwrap().auto_connect);
    profiles.save(&path).await.unwrap();
    let reloaded = Profiles::load(&path).await.unwrap();
    assert!(!reloaded.get("Public").unwrap().auto_connect);
    assert_eq!(
        fs::metadata(&path).await.unwrap().permissions().mode() & 0o777,
        0o600
    );
    for invalid in [
        "{",
        r#"{"networks":[{"ssid":"A","password":"short"}]}"#,
        r#"{"networks":[{"ssid":"A"},{"ssid":"A"}]}"#,
    ] {
        fs::write(&path, invalid).await.unwrap();
        assert!(Profiles::load(&path).await.is_err());
        assert_eq!(fs::read_to_string(&path).await.unwrap(), invalid);
    }
}

// Drive the real wifi-ctrl request and notification sockets, without touching
// the host radio, launching daemons or modifying a real network interface.
struct Supplicant {
    socket: UnixDatagram,
    monitor: PathBuf,
    status: &'static str,
}

const OFFLINE: &str = "wpa_state=DISCONNECTED\n";
const ONLINE: &str = "wpa_state=COMPLETED\nid=1\nssid=Test\nip_address=192.0.2.1\n";

impl Supplicant {
    async fn expect(&mut self, command: &str, reply: &str) {
        let mut buf = [0; 1024];
        loop {
            let (n, from) = timeout(Duration::from_secs(2), self.socket.recv_from(&mut buf))
                .await
                .unwrap_or_else(|_| panic!("missing {command}"))
                .unwrap();
            let from = from.as_pathname().unwrap();
            let request = std::str::from_utf8(&buf[..n]).unwrap();
            match request {
                "ATTACH" => {
                    self.monitor = from.into();
                    self.socket.send_to(b"OK\n", from).await.unwrap();
                }
                "STATUS" if command != "STATUS" => {
                    self.socket
                        .send_to(self.status.as_bytes(), from)
                        .await
                        .unwrap();
                }
                _ => {
                    assert_eq!(request, command);
                    self.socket.send_to(reply.as_bytes(), from).await.unwrap();
                    return;
                }
            }
        }
    }

    async fn notify(&self, message: &str) {
        self.socket
            .send_to(message.as_bytes(), &self.monitor)
            .await
            .unwrap();
    }
}

async fn elapse(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn station_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wifi.json");
    let socket = dir.path().join("wlan0");
    let mut wpa = Supplicant {
        socket: UnixDatagram::bind(&socket).unwrap(),
        monitor: PathBuf::new(),
        status: OFFLINE,
    };
    fs::write(&path, r#"{"networks":[{"ssid":"Open","password":null}]}"#)
        .await
        .unwrap();
    let (events, mut rx) = mpsc::unbounded_channel();
    let (app, _handles) = AppContext::new();
    let mut updates = app.wifi_updates.subscribe();
    let mut visible = false;
    let station = serve(
        socket.to_str().unwrap(),
        path.clone(),
        Profiles::load(&path).await.unwrap(),
        app,
        &mut rx,
        &mut visible,
        None,
    );
    let exercise = async {
        wpa.expect("SET country PL", "OK").await;
        wpa.expect("LIST_NETWORKS", "network id / ssid / bssid / flags\n")
            .await;
        wpa.expect("ADD_NETWORK", "0").await;
        wpa.expect("SET_NETWORK 0 ssid \"Open\"", "OK").await;
        wpa.expect("SET_NETWORK 0 key_mgmt NONE", "OK").await;
        wpa.expect("ENABLE_NETWORK 0", "OK").await;
        events.send(WifiEvent::Menu(true)).unwrap();
        wpa.expect("SCAN", "OK").await;
        wpa.notify("<3>CTRL-EVENT-SCAN-RESULTS").await;
        wpa.expect(
            "SCAN_RESULTS",
            "bssid / frequency / signal level / flags / ssid\n\
            aa\t2412\t-80\t[WPA2-PSK][ESS]\tTest\n\
            bb\t2412\t-42\t[WPA2-PSK][ESS]\tTest\n",
        )
        .await;
        {
            let view = updates.wait_for(|s| s.networks.len() == 2).await.unwrap();
            assert_eq!(view.networks[0].ssid, "Test");
            assert_eq!(view.networks[0].signal_dbm, Some(-42));
            assert!(!view.networks[0].open);
            assert!(view.networks[1].saved);
        }
        events.send(WifiEvent::Menu(false)).unwrap();
        for success in [false, true] {
            events
                .send(WifiEvent::Connect {
                    ssid: "Test".into(),
                    password: Some("example1".into()),
                })
                .unwrap();
            wpa.expect("ADD_NETWORK", "1").await;
            wpa.expect("SET_NETWORK 1 ssid \"Test\"", "OK").await;
            wpa.expect("SET_NETWORK 1 key_mgmt WPA-PSK", "OK").await;
            wpa.expect("SET_NETWORK 1 psk \"example1\"", "OK").await;
            wpa.expect("SELECT_NETWORK 1", "OK").await;
            drop(
                updates
                    .wait_for(|s| matches!(s.link, Link::Connecting(_)))
                    .await
                    .unwrap(),
            );
            assert!(Profiles::load(&path).await.unwrap().get("Test").is_none());
            if !success {
                wpa.notify("<3>CTRL-EVENT-SSID-TEMP-DISABLED id=1 reason=WRONG_KEY")
                    .await;
                wpa.expect("REMOVE_NETWORK 1", "OK").await;
                wpa.expect("ENABLE_NETWORK 0", "OK").await;
                drop(
                    updates
                        .wait_for(|s| s.error == Some("Wrong password"))
                        .await
                        .unwrap(),
                );
            }
        }
        wpa.status = ONLINE;
        wpa.notify("<3>CTRL-EVENT-CONNECTED").await;
        wpa.expect("SIGNAL_POLL", "RSSI=-56\n").await;
        wpa.expect("ENABLE_NETWORK 0 no-connect", "OK").await;
        {
            let view = updates
                .wait_for(|s| matches!(s.link, Link::Connected(_)))
                .await
                .unwrap();
            assert_eq!(view.signal_dbm, Some(-56));
            assert_eq!(view.ip_address.as_deref(), Some("192.0.2.1"));
        }
        assert!(
            Profiles::load(&path)
                .await
                .unwrap()
                .get("Test")
                .unwrap()
                .auto_connect
        );
        // No incoming event and the menu is closed. Polling still refreshes RSSI.
        elapse(5).await;
        wpa.expect("SIGNAL_POLL", "RSSI=-71\n").await;
        drop(
            updates
                .wait_for(|s| s.signal_dbm == Some(-71))
                .await
                .unwrap(),
        );
        events
            .send(WifiEvent::AutoConnect {
                ssid: "Test".into(),
                enabled: false,
            })
            .unwrap();
        wpa.expect("ENABLE_NETWORK 0 no-connect", "OK").await;
        assert!(
            !Profiles::load(&path)
                .await
                .unwrap()
                .get("Test")
                .unwrap()
                .auto_connect
        );
        wpa.status = OFFLINE;
        wpa.notify("<3>CTRL-EVENT-DISCONNECTED").await;
        wpa.expect("ENABLE_NETWORK 0", "OK").await;
        wpa.expect("DISABLE_NETWORK 1", "OK").await;
        drop(
            updates
                .wait_for(|s| s.link == Link::Disconnected)
                .await
                .unwrap(),
        );
        assert!(updates.borrow().signal_dbm.is_none());
        elapse(3).await;
        wpa.expect("STATUS", OFFLINE).await;
        events.send(WifiEvent::Forget("Test".into())).unwrap();
        wpa.expect("REMOVE_NETWORK 1", "OK").await;
        assert!(Profiles::load(&path).await.unwrap().get("Test").is_none());
    };
    tokio::select! {
        result = station => panic!("station stopped: {result:?}"),
        result = timeout(Duration::from_secs(25), exercise) => result.unwrap(),
    }
}

#[tokio::test]
async fn restart_keeps_active_manual_network_until_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("wlan0");
    let path = dir.path().join("wifi.json");
    fs::write(
        &path,
        r#"{"networks":[{"ssid":"Test","password":"example1","auto_connect":false}]}"#,
    )
    .await
    .unwrap();
    let mut wpa = Supplicant {
        socket: UnixDatagram::bind(&socket).unwrap(),
        monitor: PathBuf::new(),
        status: ONLINE,
    };
    let (events, mut rx) = mpsc::unbounded_channel();
    let (app, _handles) = AppContext::new();
    let mut updates = app.wifi_updates.subscribe();
    let mut visible = false;
    let station = serve(
        socket.to_str().unwrap(),
        path.clone(),
        Profiles::load(&path).await.unwrap(),
        app,
        &mut rx,
        &mut visible,
        None,
    );
    let exercise = async {
        wpa.expect("SET country PL", "OK").await;
        wpa.expect("LIST_NETWORKS",
            "network id / ssid / bssid / flags\n0\tStale\tany\t[DISABLED]\n1\tTest\tany\t[CURRENT]\n").await;
        wpa.expect("REMOVE_NETWORK 0", "OK").await;
        wpa.expect("SIGNAL_POLL", "RSSI=-59\n").await;
        drop(
            updates
                .wait_for(|s| s.link == Link::Connected("Test".into()))
                .await
                .unwrap(),
        );
        events.send(WifiEvent::Forget("Test".into())).unwrap();
        wpa.expect("REMOVE_NETWORK 1", "OK").await;
        wpa.expect("STATUS", OFFLINE).await;
        let view = updates
            .wait_for(|s| s.link == Link::Disconnected)
            .await
            .unwrap();
        assert!(view.ip_address.is_none());
        assert!(view.networks.is_empty());
        assert!(Profiles::load(&path).await.unwrap().networks.is_empty());
    };
    tokio::select! {
        result = station => panic!("station stopped: {result:?}"),
        result = timeout(Duration::from_secs(5), exercise) => result.unwrap(),
    }
}
