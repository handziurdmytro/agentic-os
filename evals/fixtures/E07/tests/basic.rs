use e07::retry::{Response, RetryPolicy, retry_with_backoff};
use std::cell::Cell;
use std::time::Duration;

fn policy() -> RetryPolicy {
    RetryPolicy {
        max_attempts: 3,
        base_delay: Duration::from_millis(100),
        max_delay: Duration::from_secs(1),
    }
}

#[tokio::test(start_paused = true)]
async fn success_needs_one_call() {
    let calls = Cell::new(0);
    let resp = retry_with_backoff(&policy(), || {
        calls.set(calls.get() + 1);
        async { Response::new(200) }
    })
    .await;
    assert_eq!(resp.status, 200);
    assert_eq!(calls.get(), 1);
}

#[tokio::test(start_paused = true)]
async fn retries_a_server_error() {
    let calls = Cell::new(0);
    let resp = retry_with_backoff(&policy(), || {
        calls.set(calls.get() + 1);
        let status = if calls.get() < 2 { 503 } else { 200 };
        async move { Response::new(status) }
    })
    .await;
    assert_eq!(resp.status, 200);
    assert_eq!(calls.get(), 2);
}
