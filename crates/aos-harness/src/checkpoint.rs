use aos_core::BoxFuture;

use crate::Result;

/// Snapshots the workdir. An error ends the run with `Error` and `Error::Checkpoint`
/// (test: crates/aos-harness/tests/checkpoints.rs::checkpoint_failure_ends_run_with_error).
pub trait Checkpointer: Send + Sync {
    /// Returns the hex git object id of the snapshot. (unchecked)
    fn snapshot(&self) -> BoxFuture<'_, Result<String>>;
}
