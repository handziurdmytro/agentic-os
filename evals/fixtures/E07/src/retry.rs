use std::future::Future;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub retry_after: Option<String>,
}

impl Response {
    pub fn new(status: u16) -> Self {
        Response {
            status,
            retry_after: None,
        }
    }

    pub fn with_retry_after(status: u16, value: &str) -> Self {
        Response {
            status,
            retry_after: Some(value.to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

pub async fn retry_with_backoff<F, Fut>(policy: &RetryPolicy, mut op: F) -> Response
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Response>,
{
    let _ = policy.max_attempts;
    op().await
}
