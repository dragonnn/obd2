//! The Lyra owns wlan0 exclusively. Keep the supplicant alive across UI restarts.
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::time::Duration;

use tokio::fs;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};

use super::Result;

pub const SOCKET: &str = "/run/wpa_supplicant/wlan0";
const IFACE: &str = "wlan0";

async fn load_modules() -> Result<()> {
    let _ = fs::write("/sys/class/rfkill/rfkill0/state", "1").await;
    for module in [
        "6.1.99/kernel/lib/crypto/libarc4.ko",
        "6.1.99/kernel/net/wireless/cfg80211.ko",
        "6.1.99/kernel/net/mac80211/mac80211.ko",
        "aic_load_fw.ko",
        "aic8800_fdrv.ko",
    ] {
        let path = Path::new("/usr/lib/modules").join(module);
        if fs::try_exists(Path::new("/sys/module").join(path.file_stem().unwrap())).await? {
            continue;
        }
        let status = Command::new("/sbin/insmod").arg(&path).status().await?;
        if !status.success() {
            warn!(module, %status, "Wi-Fi module load failed");
        }
    }
    timeout(Duration::from_secs(15), async {
        while !fs::try_exists("/sys/class/net/wlan0").await? {
            sleep(Duration::from_millis(250)).await;
        }
        Ok::<(), std::io::Error>(())
    })
    .await??;
    Ok(())
}

pub async fn start_supplicant() -> Result<()> {
    if !fs::try_exists("/sys/class/net/wlan0").await? {
        load_modules().await?;
    }
    if UnixDatagram::unbound()?.connect(SOCKET).is_err() {
        let status = Command::new("/usr/sbin/wpa_supplicant")
            .args([
                "-B",
                "-D",
                "nl80211",
                "-i",
                IFACE,
                "-C",
                "/run/wpa_supplicant",
            ])
            .status()
            .await?;
        if !status.success() {
            return Err("wpa_supplicant failed to start".into());
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct Dhcp(Option<Child>);

impl Dhcp {
    pub fn ensure_running(&mut self) -> std::io::Result<()> {
        if let Some(child) = self.0.as_mut()
            && child.try_wait()?.is_none()
        {
            return Ok(());
        }
        // Keep renewing the lease until leaving the Connected state.
        self.0 = Some(
            Command::new("/sbin/udhcpc")
                .args(["-f", "-i", IFACE])
                .kill_on_drop(true)
                .spawn()?,
        );
        Ok(())
    }

    pub async fn stop(&mut self) -> Result<()> {
        if let Some(mut dhcp) = self.0.take() {
            dhcp.kill().await?;
            // Use the same BusyBox hook to clear the lease, routes and DNS.
            let status = Command::new("/usr/share/udhcpc/default.script")
                .arg("deconfig")
                .env("interface", IFACE)
                .status()
                .await?;
            if !status.success() {
                return Err("udhcpc deconfig failed".into());
            }
        }
        Ok(())
    }
}
