//! Persist the slider's final position, keeping SD I/O off the Slint thread.
use std::io;
use std::path::Path;
use std::time::Duration;

use crate::context::AppContext;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

const FILE: &str = "brightness";
const FADE_DURATION: Duration = Duration::from_millis(480);
const SAVE_DELAY: Duration = Duration::from_millis(200);

pub async fn load(dir: &Path) -> io::Result<Option<u8>> {
    let text = match tokio::fs::read_to_string(dir.join(FILE)).await {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    text.trim()
        .parse::<u8>()
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

async fn save(dir: &Path, value: u8) -> io::Result<()> {
    crate::sd::write_setting(&dir.join(FILE), format!("{value}\n").as_bytes()).await
}

/// Run independently of Slint so even an immediate exit can flush a pending drag.
pub fn persist(ctx: &AppContext, mut changes: watch::Receiver<u8>) {
    let Some(guard) = ctx.shutdown_guard() else {
        return;
    };
    let sd = ctx.sd.clone();
    let shutdown = ctx.shutdown.token.clone();
    tokio::spawn(async move {
        let _guard = guard;
        while let Some(value) = next_change(&mut changes, &shutdown).await {
            if let Ok(dir) = sd.wait_for_mount().await
                && let Err(error) = save(dir, value).await
            {
                warn!(%error, "Cannot save brightness");
            }
        }
    });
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
async fn next_change(
    changes: &mut watch::Receiver<u8>,
    shutdown: &CancellationToken,
) -> Option<u8> {
    tokio::select! {
        biased;
        result = changes.changed() => result.ok()?,
        _ = shutdown.cancelled() => return None,
    }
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
            tokio::fs::write(root.join(FILE), bad).await.unwrap();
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
        assert_eq!(next_change(&mut rx, &token).await, None);
    }
}
