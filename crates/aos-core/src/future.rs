//! Dyn-compatible async return type for trait seams (kb/decisions/ADR-0007).

use std::future::Future;
use std::pin::Pin;

/// A boxed, `Send` future. Trait seams that may become network boundaries return this so that
/// they stay dyn-compatible (`Arc<dyn EventLog>`) without an async runtime dependency in aos-core.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
