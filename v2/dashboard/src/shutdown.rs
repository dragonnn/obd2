use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Exit,
    Restart,
    Reboot,
    PowerOff,
}

#[derive(Default)]
pub struct Shutdown {
    pub token: CancellationToken,
    action: OnceLock<Action>,
    guards: Arc<AtomicUsize>,
    dropped: Arc<Notify>,
}

// Claim zero atomically so no task can register after main has finished waiting.
const CLOSED: usize = usize::MAX;

#[must_use = "keep the guard alive until the operation completes"]
pub struct ShutdownGuard {
    guards: Arc<AtomicUsize>,
    dropped: Arc<Notify>,
}

impl Drop for ShutdownGuard {
    fn drop(&mut self) {
        self.guards.fetch_sub(1, Ordering::AcqRel);
        self.dropped.notify_waiters();
    }
}

impl Shutdown {
    pub fn guard(&self) -> Option<ShutdownGuard> {
        self.guards
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                count.checked_add(1).filter(|&n| n != CLOSED)
            })
            .ok()?;
        Some(ShutdownGuard {
            guards: self.guards.clone(),
            dropped: self.dropped.clone(),
        })
    }

    pub async fn wait_for_guards(&self) {
        loop {
            // Subscribe before checking the count, including for a drop
            // between the failed compare_exchange and the first poll.
            let dropped = self.dropped.notified();
            match self
                .guards
                .compare_exchange(0, CLOSED, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) | Err(CLOSED) => return,
                Err(_) => dropped.await,
            }
        }
    }

    pub fn request(&self, action: Action) {
        // A service stop, menu tap and UART request can race. Publish the
        // decision before waking Slint or any of the background workers.
        if self.action.set(action).is_ok() {
            info!(?action, "Dashboard shutting down");
            self.token.cancel();
        }
    }

    pub fn action(&self) -> Option<Action> {
        self.action.get().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::AppContext;

    #[tokio::test]
    async fn shutdown_waits_for_every_guard_and_closes_registration() {
        let (ctx, _) = AppContext::new();
        let first = ctx.shutdown_guard().unwrap();
        let other = ctx.clone();
        let second = other.shutdown_guard().unwrap();
        ctx.shutdown.request(Action::Exit);
        let wait = ctx.shutdown.wait_for_guards();
        tokio::pin!(wait);
        tokio::select! {
            biased;
            _ = &mut wait => panic!("both guards are live"),
            _ = tokio::task::yield_now() => {}
        }
        drop(first);
        tokio::select! {
            biased;
            _ = &mut wait => panic!("one guard is live"),
            _ = tokio::task::yield_now() => {}
        }
        drop(second);
        tokio::time::timeout(std::time::Duration::from_secs(1), wait)
            .await
            .unwrap();
        assert!(other.shutdown_guard().is_none());
    }

    #[tokio::test]
    async fn dropped_before_wait_and_aborted_tasks_release_their_guards() {
        let (ctx, _) = AppContext::new();
        drop(ctx.shutdown_guard().unwrap());
        let guard = ctx.shutdown_guard().unwrap();
        let task = tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        task.abort();
        let _ = task.await;
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            ctx.shutdown.wait_for_guards(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn guarded_write_outlives_the_cancelled_caller() {
        let (ctx, _) = AppContext::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings");
        let target = path.clone();
        let guard = ctx.shutdown_guard().unwrap();
        let token = ctx.shutdown.token.clone();
        // Detach the task just as the Wi-Fi state machine can do at shutdown.
        tokio::spawn(async move {
            let _guard = guard;
            token.cancelled().await;
            crate::sd::write_setting(&target, b"saved").await.unwrap();
        });
        ctx.shutdown.request(Action::Exit);
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            ctx.shutdown.wait_for_guards(),
        )
        .await
        .unwrap();
        assert_eq!(tokio::fs::read(path).await.unwrap(), b"saved");
    }

    #[tokio::test]
    async fn first_request_wakes_workers_and_late_listeners() {
        let (ctx, _) = AppContext::new();
        let worker = ctx.clone();
        let listener = tokio::spawn(async move {
            worker.shutdown.token.cancelled().await;
            worker.shutdown.action()
        });
        tokio::task::yield_now().await;
        ctx.shutdown.request(Action::PowerOff);
        ctx.shutdown.request(Action::Reboot);
        ctx.shutdown.request(Action::Exit);
        assert!(ctx.shutdown.token.is_cancelled());
        assert_eq!(listener.await.unwrap(), Some(Action::PowerOff));
        assert_eq!(ctx.shutdown.token.run_until_cancelled(async {}).await, None);
    }
}
