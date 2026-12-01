use std::fs;
use std::process::Command;
use std::{thread, time::Duration};

pub fn start_debug_wifi_in_background() {
    thread::spawn(|| {
        eprintln!("debug Wi-Fi: delaying setup for 5 seconds");
        thread::sleep(Duration::from_secs(5));
        start_debug_wifi();
    });
}

#[cfg(not(feature = "board-kms"))]
fn start_debug_wifi() {}

#[cfg(feature = "board-kms")]
fn start_debug_wifi() {
    eprintln!("debug Wi-Fi: starting setup before Slint");

    let run = |program: &str, args: &[&str]| {
        eprintln!("debug Wi-Fi: running {} {:?}", program, args);
        match Command::new(program).args(args).status() {
            Ok(status) => {
                eprintln!("debug Wi-Fi: {} exited with {}", program, status);
                status.success()
            }
            Err(error) => {
                eprintln!("debug Wi-Fi: {} failed: {}", program, error);
                false
            }
        }
    };

    // The AIC driver is built as an out-of-tree module and depends on the
    // mac80211/cfg80211 stack. Because this debug path uses direct insmod,
    // load that dependency chain explicitly instead of relying on modprobe.
    // The rfkill write is harmless when this board exposes no rfkill entry.
    let _ = fs::write("/sys/class/rfkill/rfkill0/state", "1");
    run(
        "/sbin/insmod",
        &["/usr/lib/modules/6.1.99/kernel/lib/crypto/libarc4.ko"],
    );
    run(
        "/sbin/insmod",
        &["/usr/lib/modules/6.1.99/kernel/net/wireless/cfg80211.ko"],
    );
    run(
        "/sbin/insmod",
        &["/usr/lib/modules/6.1.99/kernel/net/mac80211/mac80211.ko"],
    );
    run("/sbin/insmod", &["/usr/lib/modules/aic_load_fw.ko"]);
    run("/sbin/insmod", &["/usr/lib/modules/aic8800_fdrv.ko"]);

    let config = r#"ctrl_interface=/run/wpa_supplicant
update_config=0
country=PL

network={
    ssid="dragonn2"
    psk="Twb3MRYd"
    key_mgmt=WPA-PSK
}
"#;
    if fs::write("/run/wpa_supplicant-debug.conf", config).is_err() {
        eprintln!("debug Wi-Fi: cannot write wpa_supplicant configuration");
        return;
    }

    let mut wlan_ready = false;
    for _ in 0..60 {
        if run("/sbin/ip", &["link", "show", "wlan0"]) {
            wlan_ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    if !wlan_ready {
        eprintln!("debug Wi-Fi: wlan0 did not appear; continuing to Slint");
        return;
    }

    run("/sbin/ip", &["link", "set", "wlan0", "up"]);
    run(
        "/usr/sbin/wpa_supplicant",
        &["-B", "-i", "wlan0", "-c", "/run/wpa_supplicant-debug.conf"],
    );
    thread::sleep(Duration::from_secs(3));
    run("/sbin/ip", &["addr", "flush", "dev", "wlan0"]);
    run(
        "/sbin/ip",
        &["addr", "add", "192.168.89.107/21", "dev", "wlan0"],
    );
    run("/sbin/ip", &["link", "set", "wlan0", "up"]);

    // S50sshd is retained in the image by the Buildroot OpenSSH package.
    run("/etc/init.d/S50sshd", &["start"]);
    eprintln!("debug Wi-Fi: setup finished; continuing to Slint");
}
