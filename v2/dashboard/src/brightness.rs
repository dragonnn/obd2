//! Persist the slider's final position, keeping SD I/O off the Slint thread.
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use tempfile::NamedTempFile;
use tokio::sync::watch;
use tokio::task::spawn_blocking;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

const FILE: &str = "brightness";
const FADE_DURATION: Duration = Duration::from_millis(480);
const SAVE_DELAY: Duration = Duration::from_millis(200);

pub async fn load(dir: &Path) -> io::Result<Option<u8>> {
    let path = dir.join(FILE);
    let text = match spawn_blocking(move || fs::read_to_string(path)).await? {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    text.trim()
        .parse::<u8>()
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub async fn save(dir: &Path, value: u8) -> io::Result<()> {
    let dir = dir.to_owned();
    spawn_blocking(move || {
        let mut file = NamedTempFile::new_in(&dir)?;
        writeln!(file, "{value}")?;
        file.as_file().sync_all()?;
        file.persist(dir.join(FILE))?;
        File::open(dir)?.sync_all()
    })
    .await?
}

/// Pace the backlight independently of Slint's software renderer. Skip late
/// ticks instead of catching up with a burst of writes.
pub async fn fade(
    from: i32,
    to: i32,
    changes: watch::Receiver<u8>,
    shutdown: CancellationToken,
    mut apply: impl FnMut(i32),
) {
    if from == to {
        return;
    }
    let start = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last = from;
    let mut steps = 0;
    while last != to {
        tick.tick().await;
        // Hold the read lock through this write. A slider move publishes
        // before writing the panel, so its value always wins a concurrent tick.
        let slider = changes.borrow();
        if shutdown.is_cancelled() || slider.has_changed() {
            return;
        }
        let t = (start.elapsed().as_secs_f32() / FADE_DURATION.as_secs_f32()).min(1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        let value = from + ((to - from) as f32 * eased).round() as i32;
        if value != last {
            apply(value);
            last = value;
            steps += 1;
        }
    }
    info!(
        from,
        to,
        steps,
        elapsed_ms = start.elapsed().as_millis(),
        "Restored boot brightness"
    );
}

/// Collapse a drag into one write. A pending change is due immediately on shutdown.
pub async fn next_change(
    changes: &mut watch::Receiver<u8>,
    shutdown: &CancellationToken,
) -> Option<u8> {
    changes.changed().await.ok()?;
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(SAVE_DELAY) => break,
            result = changes.changed() => if result.is_err() { break; },
        }
    }
    Some(*changes.borrow_and_update())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn fade_reaches_the_target_without_duplicate_writes() {
        let (_tx, rx) = watch::channel(0);
        let token = CancellationToken::new();
        for (from, to) in [(128, 46), (128, 255), (1, 0), (46, 46)] {
            let mut values = vec![from];
            fade(from, to, rx.clone(), token.clone(), |value| {
                values.push(value)
            })
            .await;
            assert_eq!(values.last(), Some(&to));
            assert!(
                values
                    .windows(2)
                    .all(|pair| pair[0].cmp(&pair[1]) == from.cmp(&to))
            );
            if (from - to).abs() > 1 {
                assert!(values.len() > 20);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn slider_interrupts_fade_and_remains_pending_for_save() {
        let (tx, mut rx) = watch::channel(128);
        let token = CancellationToken::new();
        let mut writes = Vec::new();
        let drag = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.send_replace(80);
        };
        let fade_in_progress = fade(128, 46, rx.clone(), token.clone(), |value| {
            writes.push(value)
        });
        tokio::join!(drag, fade_in_progress);
        assert!(!writes.is_empty());
        assert!(writes.iter().all(|&value| value > 80));
        assert_eq!(next_change(&mut rx, &token).await, Some(80));
        token.cancel();
        fade(80, 46, rx, token, |_| panic!("write during shutdown")).await;
    }

    #[tokio::test]
    async fn missing_invalid_and_updated_values() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(load(root).await.unwrap(), None);
        for bad in ["", "-1", "256", "bright"] {
            fs::write(root.join(FILE), bad).unwrap();
            assert_eq!(
                load(root).await.unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        for value in [0, 255, 46] {
            save(root, value).await.unwrap();
            assert_eq!(load(root).await.unwrap(), Some(value));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn drag_saves_once_and_shutdown_flushes_the_last_change() {
        let (tx, mut rx) = watch::channel(255);
        let token = CancellationToken::new();
        let start = tokio::time::Instant::now();
        let drag = async {
            tx.send_replace(80);
            tokio::time::sleep(SAVE_DELAY / 2).await;
            tx.send_replace(46);
        };
        let ((), value) = tokio::join!(drag, next_change(&mut rx, &token));
        assert_eq!(value, Some(46));
        assert_eq!(start.elapsed(), SAVE_DELAY + SAVE_DELAY / 2);
        assert!(!rx.has_changed().unwrap());

        let start = tokio::time::Instant::now();
        tx.send_replace(60);
        token.cancel();
        assert_eq!(next_change(&mut rx, &token).await, Some(60));
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}
