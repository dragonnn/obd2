//! One boot attempt on the blocking pool. Both mounts outlive the dashboard.
use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::watch;

const DEVICE: &str = "/dev/mmcblk0p1";
const CARD: &str = "/mnt/sdcard";
const LOG: &str = "/var/log";

#[derive(Clone, Debug)]
pub enum MountError {
    Missing,
    Failed(Arc<io::Error>),
    WorkerStopped,
}

impl From<io::Error> for MountError {
    fn from(error: io::Error) -> Self {
        Self::Failed(Arc::new(error))
    }
}

impl std::fmt::Display for MountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("SD card unavailable"),
            Self::Failed(error) => write!(f, "cannot mount SD card: {error}"),
            Self::WorkerStopped => f.write_str("SD worker stopped before reporting a result"),
        }
    }
}

impl std::error::Error for MountError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Failed(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

pub type MountResult = Result<&'static Path, MountError>;

#[derive(Clone)]
pub struct SdCard {
    result: watch::Receiver<Option<MountResult>>,
}

pub struct MountWorker {
    result: watch::Sender<Option<MountResult>>,
}

impl SdCard {
    pub fn new() -> (Self, MountWorker) {
        let (tx, result) = watch::channel(None);
        (Self { result }, MountWorker { result: tx })
    }

    /// Wait for this boot's mount attempt. Late callers get the same result
    /// immediately, even after the worker has finished setting up logs.
    pub async fn wait_for_mount(&self) -> MountResult {
        let mut rx = self.result.clone();
        loop {
            if let Some(result) = rx.borrow_and_update().clone() {
                return result;
            }
            rx.changed().await.map_err(|_| MountError::WorkerStopped)?;
        }
    }
}

impl MountWorker {
    pub fn run(self) {
        let started = Instant::now();
        let result = mount_card();
        // Wi-Fi can read profiles before fish and log setup finish.
        self.result.send_replace(Some(result.clone()));
        let elapsed_ms = started.elapsed().as_millis();
        match result {
            Ok(_) => info!(elapsed_ms, "SD card mounted"),
            Err(MountError::Missing) => return info!(elapsed_ms, "SD card unavailable"),
            Err(error) => return warn!(%error, elapsed_ms, "SD card mount failed"),
        }
        if let Err(error) = prepare_fish() {
            warn!(%error, "Cannot prepare fish configuration on SD card");
        }
        if let Err(error) = persist_logs() {
            warn!(%error, "Cannot persist boot logs on SD card");
        }
    }
}

fn mount(args: &[&str]) -> io::Result<()> {
    let output = Command::new("/bin/mount").args(args).output()?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!(
            "mount ({}): {}",
            output.status,
            detail.trim()
        )));
    }
    Ok(())
}

fn card_mounted(mounts: &str) -> io::Result<bool> {
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let source = fields.next();
        if fields.next() == Some(CARD) {
            if source == Some(DEVICE) && fields.next() == Some("ext4") {
                return Ok(true);
            }
            return Err(io::Error::other("unexpected filesystem on /mnt/sdcard"));
        }
    }
    Ok(false)
}

fn mount_card() -> MountResult {
    if !cfg!(feature = "board-kms") {
        return Err(MountError::Missing);
    }
    if card_mounted(&fs::read_to_string("/proc/self/mounts")?)? {
        return Ok(Path::new(CARD));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !Path::new(DEVICE).try_exists()? {
        if Instant::now() >= deadline {
            return Err(MountError::Missing);
        }
        thread::sleep(Duration::from_millis(200));
    }
    mount(&["-t", "ext4", "-o", "noatime,nodiratime", DEVICE, CARD])?;
    Ok(Path::new(CARD))
}

fn prepare_fish() -> io::Result<()> {
    let fish = Path::new(CARD).join("fish");
    fs::create_dir_all(fish.join("completions"))?;
    fs::set_permissions(fish, Permissions::from_mode(0o700))
}

fn persist_logs() -> io::Result<()> {
    // A restart must never stack another bind mount or append logs to themselves.
    let mounts = fs::read_to_string("/proc/self/mounts")?;
    if mounts.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.nth(1) == Some(LOG) && fields.next() != Some("tmpfs")
    }) {
        return Ok(());
    }

    fs::create_dir_all("/mnt/sdcard/log")?;
    let early = File::open(LOG)?;
    mount(&["--bind", "/mnt/sdcard/log", LOG])?;

    // BusyBox syslogd reopens its log on the first write in a new second.
    // Keep a handle to the hidden tmpfs while it finishes writing there.
    thread::sleep(Duration::from_secs(1));
    let tmpfs = Path::new("/proc/self/fd").join(early.as_raw_fd().to_string());
    append_logs(&tmpfs, Path::new(LOG))
}

fn append_logs(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            let mut input = File::open(entry.path())?;
            let mut output = OpenOptions::new()
                .create(true)
                .append(true)
                .open(to.join(entry.file_name()))?;
            io::copy(&mut input, &mut output)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_and_late_callers_share_the_mount() {
        let (sd, worker) = SdCard::new();
        let ui = sd.clone();
        let waits = async { tokio::join!(sd.wait_for_mount(), ui.wait_for_mount()) };
        tokio::pin!(waits);
        tokio::select! {
            biased;
            _ = &mut waits => panic!("mount result reported before the probe finished"),
            _ = tokio::task::yield_now() => {}
        }
        worker.result.send_replace(Some(Ok(Path::new(CARD))));
        drop(worker);
        let (wifi_result, ui_result) = waits.await;
        for result in [wifi_result, ui_result, sd.wait_for_mount().await] {
            assert_eq!(result.unwrap(), Path::new(CARD));
        }
    }

    #[tokio::test]
    async fn reports_absence_failure_and_worker_shutdown() {
        let (sd, worker) = SdCard::new();
        worker.result.send_replace(Some(Err(MountError::Missing)));
        assert!(matches!(
            sd.wait_for_mount().await,
            Err(MountError::Missing)
        ));

        let (sd, worker) = SdCard::new();
        let cause = io::Error::from(io::ErrorKind::PermissionDenied);
        worker.result.send_replace(Some(Err(cause.into())));
        drop(worker);
        assert!(matches!(sd.wait_for_mount().await,
            Err(MountError::Failed(e)) if e.kind() == io::ErrorKind::PermissionDenied));

        let (sd, worker) = SdCard::new();
        drop(worker);
        assert!(matches!(
            sd.wait_for_mount().await,
            Err(MountError::WorkerStopped)
        ));
    }

    #[test]
    fn only_reuse_the_expected_card() {
        assert!(!card_mounted("/dev/mmcblk0p1 /var/log ext4 rw 0 0").unwrap());
        assert!(card_mounted("/dev/mmcblk0p1 /mnt/sdcard ext4 rw 0 0").unwrap());
        assert!(card_mounted("tmpfs /mnt/sdcard tmpfs rw 0 0").is_err());
    }

    #[test]
    fn keeps_previous_boot_messages() {
        let tmp = tempfile::tempdir().unwrap();
        let card = tempfile::tempdir().unwrap();
        let messages = card.path().join("messages");
        fs::write(&messages, "previous\n").unwrap();
        fs::write(tmp.path().join("messages"), "boot\n").unwrap();
        append_logs(tmp.path(), card.path()).unwrap();
        assert_eq!(fs::read_to_string(messages).unwrap(), "previous\nboot\n");
    }
}
