//! Mount the card once at boot. Both mounts outlive the dashboard.
use std::fs::Permissions;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::sleep;

use crate::{SdState, context::AppContext};
use tokio::sync::{mpsc, watch};

mod storage;

pub enum SdEvent {
    Refresh,
    Format(u64),
}

#[derive(Default)]
pub struct SdSnapshot {
    pub state: SdState,
    pub details: storage::Details,
    pub busy: bool,
    pub formatting: bool,
    pub message: String,
}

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

pub struct SdHandles {
    events: mpsc::UnboundedReceiver<SdEvent>,
    result: watch::Sender<Option<MountResult>>,
}

impl SdCard {
    pub fn new() -> (Self, mpsc::UnboundedSender<SdEvent>, SdHandles) {
        let (tx, result) = watch::channel(None);
        let (send, events) = mpsc::unbounded_channel();
        (Self { result }, send, SdHandles { events, result: tx })
    }

    /// Subscribe before loading profiles so formatting cannot leave old
    /// credentials in memory or write them back onto the new filesystem.
    pub fn mount_changed(
        &self,
    ) -> impl Future<Output = Result<(), watch::error::RecvError>> + use<> {
        let mut rx = self.result.clone();
        rx.mark_unchanged();
        async move { rx.changed().await }
    }

    /// Wait for the current mount attempt. Late callers get the same result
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

/// Write directly, keeping both new and existing settings files owner-only.
pub async fn write_setting(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .await?;
    file.set_permissions(Permissions::from_mode(0o600)).await?;
    file.write_all(bytes).await?;
    file.flush().await?;
    file.sync_all().await
}

pub async fn start(ctx: AppContext, mut handles: SdHandles) {
    if ctx.shutdown.token.is_cancelled() {
        return;
    }
    let Some(startup) = ctx.shutdown_guard() else {
        return;
    };
    let started = Instant::now();
    let result = mount_card(&ctx.shutdown.token).await;
    let state = match &result {
        Ok(_) => SdState::Mounted,
        Err(MountError::Missing) => SdState::Missing,
        Err(error) => {
            warn!(%error, "SD card mount failed");
            SdState::Failed
        }
    };
    handles.result.send_replace(Some(result));
    ctx.sd_updates.send_modify(|info| info.state = state);
    info!(
        ?state,
        elapsed_ms = started.elapsed().as_millis(),
        "SD card"
    );
    if state == SdState::Mounted {
        if let Err(error) = prepare_fish().await {
            warn!(%error, "Cannot prepare fish configuration on SD card");
        }
        if let Err(error) = persist_logs().await {
            warn!(%error, "Cannot persist boot logs on SD card");
        }
    }
    drop(startup);

    // Stop taking requests on shutdown, but finish an active format and remount.
    loop {
        let event = tokio::select! {
            biased;
            _ = ctx.shutdown.token.cancelled() => return,
            event = handles.events.recv() => match event {
                Some(event) => event,
                None => return,
            },
        };
        let Some(_guard) = ctx.shutdown_guard() else {
            return;
        };
        let formatting = matches!(event, SdEvent::Format(_));
        ctx.sd_updates.send_modify(|info| {
            info.busy = true;
            info.formatting = formatting;
            info.message.clear();
            if formatting {
                info.state = SdState::Mounting;
            }
        });
        let mut message = String::new();
        if let SdEvent::Format(disk) = event {
            handles.result.send_replace(None);
            message = match storage::format(disk).await {
                Ok(()) => "SD card formatted".into(),
                Err(error) => {
                    warn!(%error, "SD format failed");
                    error.to_string()
                }
            };
        }
        let details = storage::inspect().await;
        let state = if details.mounted {
            SdState::Mounted
        } else if details.present {
            SdState::Failed
        } else {
            SdState::Missing
        };
        if formatting {
            let mount = match state {
                SdState::Mounted => Ok(Path::new(CARD)),
                SdState::Missing => Err(MountError::Missing),
                _ => Err(io::Error::other("SD card not mounted").into()),
            };
            handles.result.send_replace(Some(mount));
        }
        ctx.sd_updates.send_replace(SdSnapshot {
            state,
            details,
            message,
            ..Default::default()
        });
    }
}

async fn mount(args: &[&str]) -> io::Result<()> {
    let output = Command::new("/bin/mount").args(args).output().await?;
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

async fn mount_card(shutdown: &tokio_util::sync::CancellationToken) -> MountResult {
    if !cfg!(feature = "board-kms") {
        return Err(MountError::Missing);
    }
    if card_mounted(&fs::read_to_string("/proc/self/mounts").await?)? {
        return Ok(Path::new(CARD));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fs::try_exists(DEVICE).await? {
        if Instant::now() >= deadline {
            return Err(MountError::Missing);
        }
        tokio::select! {
            _ = shutdown.cancelled() => return Err(MountError::WorkerStopped),
            _ = sleep(Duration::from_millis(200)) => {}
        }
    }
    mount(&["-t", "ext4", "-o", "noatime,nodiratime", DEVICE, CARD]).await?;
    Ok(Path::new(CARD))
}

async fn prepare_fish() -> io::Result<()> {
    let fish = Path::new(CARD).join("fish");
    fs::create_dir_all(fish.join("completions")).await?;
    fs::set_permissions(fish, Permissions::from_mode(0o700)).await
}

async fn persist_logs() -> io::Result<()> {
    // A restart must never stack another bind mount or append logs to themselves.
    let mounts = fs::read_to_string("/proc/self/mounts").await?;
    if mounts.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.nth(1) == Some(LOG) && fields.next() != Some("tmpfs")
    }) {
        return Ok(());
    }

    fs::create_dir_all("/mnt/sdcard/log").await?;
    let early = File::open(LOG).await?;
    mount(&["--bind", "/mnt/sdcard/log", LOG]).await?;

    // BusyBox syslogd reopens its log on the first write in a new second.
    // Keep a handle to the hidden tmpfs while it finishes writing there.
    sleep(Duration::from_secs(1)).await;
    let tmpfs = Path::new("/proc/self/fd").join(early.as_raw_fd().to_string());
    append_logs(&tmpfs, Path::new(LOG)).await
}

async fn append_logs(from: &Path, to: &Path) -> io::Result<()> {
    let mut entries = fs::read_dir(from).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_type().await?.is_file() {
            let mut input = File::open(entry.path()).await?;
            let mut output = OpenOptions::new()
                .create(true)
                .append(true)
                .open(to.join(entry.file_name()))
                .await?;
            tokio::io::copy(&mut input, &mut output).await?;
            output.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_and_late_callers_share_the_mount() {
        let (sd, _, worker) = SdCard::new();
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
        let (sd, _, worker) = SdCard::new();
        worker.result.send_replace(Some(Err(MountError::Missing)));
        assert!(matches!(
            sd.wait_for_mount().await,
            Err(MountError::Missing)
        ));

        let (sd, _, worker) = SdCard::new();
        let cause = io::Error::from(io::ErrorKind::PermissionDenied);
        worker.result.send_replace(Some(Err(cause.into())));
        drop(worker);
        assert!(matches!(sd.wait_for_mount().await,
            Err(MountError::Failed(e)) if e.kind() == io::ErrorKind::PermissionDenied));

        let (sd, _, worker) = SdCard::new();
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

    #[tokio::test]
    async fn direct_settings_writes_truncate_and_reject_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        let link = dir.path().join("link");
        write_setting(&target, b"longer").await.unwrap();
        write_setting(&target, b"new").await.unwrap();
        fs::symlink(&target, &link).await.unwrap();
        assert!(write_setting(&link, b"oops").await.is_err());
        assert_eq!(fs::read(&target).await.unwrap(), b"new");
    }

    #[tokio::test]
    async fn keeps_previous_boot_messages() {
        let tmp = tempfile::tempdir().unwrap();
        let card = tempfile::tempdir().unwrap();
        let messages = card.path().join("messages");
        fs::write(&messages, "previous\n").await.unwrap();
        fs::write(tmp.path().join("messages"), "boot\n")
            .await
            .unwrap();
        append_logs(tmp.path(), card.path()).await.unwrap();
        assert_eq!(
            fs::read_to_string(messages).await.unwrap(),
            "previous\nboot\n"
        );
    }
}
