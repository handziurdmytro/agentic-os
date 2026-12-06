use std::sync::Arc;

use tokio::sync::watch;

/// Clones share one flag. Once set it stays set; `cancel` is idempotent
/// (test: crates/aos-harness/tests/cancel.rs::cancel_before_start_makes_no_model_call).
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    tx: Arc<watch::Sender<bool>>,
}

impl CancelToken {
    pub fn cancel(&self) {
        self.tx.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    /// Returns at once when already cancelled, so a cancel before the first poll is never lost
    /// (test: crates/aos-harness/tests/cancel.rs::cancelled_returns_at_once_when_already_set).
    pub async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        if rx.wait_for(|cancelled| *cancelled).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
