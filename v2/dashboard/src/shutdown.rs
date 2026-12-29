use std::sync::OnceLock;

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
}

impl Shutdown {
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
