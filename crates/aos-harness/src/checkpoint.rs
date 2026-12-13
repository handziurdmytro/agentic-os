use aos_core::BoxFuture;

use crate::Result;

pub trait Checkpointer: Send + Sync {
    fn snapshot(&self) -> BoxFuture<'_, Result<String>>;
}
