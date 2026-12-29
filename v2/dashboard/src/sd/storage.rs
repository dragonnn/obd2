//! Storage details are read on demand, off the UI thread.
use super::*;
use std::os::unix::fs::{FileTypeExt, MetadataExt};

#[derive(Default)]
pub struct Details {
    pub slot: String,
    pub flashed: String,
    pub usage: Option<Usage>,
    pub disk: Option<u64>,
    pub mounted: bool,
    pub present: bool,
}

pub struct Usage {
    pub used: String,
    pub free: String,
    pub total: String,
    pub fraction: f32,
}

fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if value < 1024.0 || unit == "TiB" {
            return format!("{value:.1} {unit}");
        }
        value /= 1024.0;
    }
    unreachable!()
}

fn usage(blocks: u64, free: u64, unit: u64) -> Option<Usage> {
    if blocks == 0 || free > blocks || unit == 0 {
        return None;
    }
    Some(Usage {
        used: size((blocks - free).checked_mul(unit)?),
        free: size(free.checked_mul(unit)?),
        total: size(blocks.checked_mul(unit)?),
        fraction: (blocks - free) as f32 / blocks as f32,
    })
}

fn slot_info(status: &str) -> (String, String) {
    let field = |key| status.split_whitespace().find_map(|s| s.strip_prefix(key));
    let slot = match field("running=") {
        Some("app_a") => "A",
        Some("app_b") => "B",
        _ => return Default::default(),
    };
    let flashed = field("flashed_at=")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&t| t > 0)
        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default();
    (slot.into(), flashed)
}

pub async fn inspect() -> Details {
    let mut details = Details::default();
    if !cfg!(feature = "board-kms") {
        return details;
    }
    if let Ok(out) = Command::new("/usr/sbin/obd2-slot")
        .arg("status")
        .output()
        .await
        && out.status.success()
    {
        (details.slot, details.flashed) = slot_info(&String::from_utf8_lossy(&out.stdout));
    }
    details.present = fs::try_exists(DEVICE).await.unwrap_or(false);
    details.mounted = mounted().await;
    if details.mounted
        && let Ok(v) = rustix::fs::statvfs(CARD)
    {
        // The dashboard runs as root and can use ext4's reserved blocks.
        details.usage = usage(v.f_blocks, v.f_bfree, v.f_frsize);
    }
    details.disk = disk_id().await.ok();
    details
}

async fn mounted() -> bool {
    fs::read_to_string("/proc/self/mounts")
        .await
        .and_then(|s| card_mounted(&s))
        .unwrap_or(false)
}

async fn disk_id() -> io::Result<u64> {
    let dev = fs::symlink_metadata(DEVICE).await?;
    if !cfg!(feature = "board-kms")
        || !dev.file_type().is_block_device()
        || dev.rdev() != rustix::fs::makedev(179, 1)
        || fs::read_to_string("/sys/class/block/mmcblk0/device/type")
            .await?
            .trim()
            != "SD"
        || fs::read_to_string("/sys/class/block/mmcblk0p1/partition")
            .await?
            .trim()
            != "1"
    {
        return Err(io::Error::other("unexpected SD device"));
    }
    fs::read_to_string("/sys/class/block/mmcblk0/diskseq")
        .await?
        .trim()
        .parse()
        .map_err(io::Error::other)
}

#[derive(Default, Debug, PartialEq)]
struct Mounts {
    card: bool,
    logs: bool,
}

// Refuse unexpected mounts, even if a different device node aliases the card.
fn mounts(info: &str) -> io::Result<Mounts> {
    let mut found = Mounts::default();
    for line in info.lines() {
        let mut fields = line.split_whitespace().skip(2);
        let (Some(dev), Some(root), Some(path)) = (fields.next(), fields.next(), fields.next())
        else {
            return Err(io::Error::other("cannot verify mount table"));
        };
        match (dev, root, path) {
            ("179:1", "/", CARD) if !found.card => found.card = true,
            ("179:1", "/log", LOG) if !found.logs => found.logs = true,
            (_, _, LOG) if line.contains(" - tmpfs ") => {}
            ("179:1", _, _) | (_, _, CARD | LOG) => {
                return Err(io::Error::other("unexpected mount"));
            }
            _ => {}
        }
    }
    Ok(found)
}

async fn run(program: &str, args: &[&str]) -> io::Result<()> {
    let out = Command::new(program).args(args).output().await?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{program} {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

async fn mkfs(device: &str) -> io::Result<()> {
    run(
        "/sbin/mkfs.ext4",
        &[
            "-F",
            "-L",
            "LYRA_SD",
            "-O",
            "^orphan_file",
            "-J",
            "size=32",
            "-E",
            "nodiscard",
            device,
        ],
    )
    .await
}

const SYSLOG: &str = "/etc/init.d/S01syslogd";

async fn layout() -> io::Result<Mounts> {
    mounts(&fs::read_to_string("/proc/self/mountinfo").await?)
}

async fn detach(path: &str) -> io::Result<()> {
    // syslogd may take a moment to release its open file after SIGTERM.
    for _ in 0..10 {
        if run("/bin/umount", &[path]).await.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err(io::Error::other("Card busy. Close files and try again."))
}

async fn erase(expected: u64, before: &Mounts) -> io::Result<()> {
    if before.logs {
        detach(LOG).await?;
    }
    if before.card {
        detach(CARD).await?;
    }
    // Never force an unmount. Recheck both the disk and all mounts just
    // before mkfs, including cards swapped while the dialog was open.
    if disk_id().await? != expected || layout().await? != Mounts::default() {
        return Err(io::Error::other("Card changed or still mounted"));
    }
    mkfs(DEVICE).await
}

async fn restore() -> io::Result<()> {
    if !mounted().await {
        mount(&["-t", "ext4", "-o", "noatime,nodiratime", DEVICE, CARD]).await?;
    }
    prepare_fish().await?;
    if !layout().await?.logs {
        fs::create_dir_all("/mnt/sdcard/log").await?;
        mount(&["--bind", "/mnt/sdcard/log", LOG]).await?;
    }
    Ok(())
}

pub(super) async fn format(expected: u64) -> io::Result<()> {
    if !cfg!(feature = "board-kms") || disk_id().await? != expected {
        return Err(io::Error::other("Card changed. Refresh and try again."));
    }
    let before = layout().await?;
    // The launcher and updates take this same lock.
    let lock = OpenOptions::new()
        .write(true)
        .open("/run/obd2-dashboard.lock")
        .await?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive)
        .map_err(|_| io::Error::other("Dashboard update in progress"))?;
    run(SYSLOG, &["stop"]).await?;
    let result = erase(expected, &before).await;
    // Always try to restore service, including on EBUSY and mkfs errors.
    let remount = if disk_id().await.ok() == Some(expected) {
        restore().await
    } else {
        Err(io::Error::other("Card was removed"))
    };
    let logging = run(SYSLOG, &["start"]).await;
    if let Err(error) = &remount {
        warn!(%error, "Cannot restore SD mounts");
    }
    if let Err(error) = &logging {
        warn!(%error, "Cannot restart syslog");
    }
    result?;
    remount.map_err(|_| io::Error::other("Formatted, but could not restore SD mounts"))?;
    logging.map_err(|_| io::Error::other("Formatted, but logging did not restart"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_actual_slot_and_host_utc() {
        let (slot, flashed) = slot_info("selected=app_a running=app_b flashed_at=1735689600");
        assert_eq!(slot, "B");
        assert_eq!(flashed, "2025-01-01 00:00 UTC");
        assert_eq!(
            slot_info("running=app_a flashed_at=0"),
            ("A".into(), String::new())
        );
        assert_eq!(slot_info("running=none flashed_at=1"), Default::default());
    }

    #[test]
    fn space_handles_large_cards_and_invalid_values() {
        let u = usage(16_777_216, 4_194_304, 4096).unwrap();
        assert_eq!(
            (u.used.as_str(), u.free.as_str(), u.total.as_str()),
            ("48.0 GiB", "16.0 GiB", "64.0 GiB")
        );
        assert_eq!(u.fraction, 0.75);
        assert!(usage(0, 0, 4096).is_none());
        assert!(usage(1, 2, 4096).is_none());
    }

    #[test]
    fn only_expected_mounts_are_detachable() {
        let tmp = "27 16 0:22 / /var/log rw - tmpfs tmpfs rw\n";
        let mounts_ok = format!(
            "{tmp}29 16 179:1 / /mnt/sdcard rw - ext4 /dev/mmcblk0p1 rw\n30 27 179:1 /log /var/log rw - ext4 /dev/mmcblk0p1 rw\n"
        );
        assert_eq!(
            mounts(&mounts_ok).unwrap(),
            Mounts {
                card: true,
                logs: true
            }
        );
        assert_eq!(mounts(tmp).unwrap(), Mounts::default());
        assert!(mounts(&(mounts_ok.clone() + "32 16 179:1 / /mnt/other rw")).is_err());
        assert!(mounts(&mounts_ok.replace("179:1", "8:1")).is_err());
        assert!(mounts(&mounts_ok.replace("/log /var/log", "/other /var/log")).is_err());
    }

    #[cfg(not(feature = "board-kms"))]
    #[tokio::test]
    async fn desktop_cannot_format() {
        assert!(format(1).await.is_err());
    }

    #[tokio::test]
    #[ignore = "requires host e2fsprogs"]
    async fn formats_only_a_disposable_file() {
        let image = tempfile::NamedTempFile::new().unwrap();
        File::options()
            .write(true)
            .open(image.path())
            .await
            .unwrap()
            .set_len(512 * 1024 * 1024)
            .await
            .unwrap();
        mkfs(image.path().to_str().unwrap()).await.unwrap();
        let out = Command::new("tune2fs")
            .arg("-l")
            .arg(image.path())
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
        let info = String::from_utf8_lossy(&out.stdout);
        assert!(
            info.contains("LYRA_SD")
                && info.contains("has_journal")
                && !info.contains("orphan_file")
        );
    }
}
