use e07::retry::{Response, RetryPolicy, retry_with_backoff};
use std::cell::{Cell, RefCell};
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

const SLACK: Duration = Duration::from_millis(3);

fn policy(max_attempts: u32, max_delay: Duration) -> RetryPolicy {
    RetryPolicy {
        max_attempts,
        base_delay: Duration::from_millis(100),
        max_delay,
    }
}

async fn run(policy: &RetryPolicy, script: Vec<Response>) -> (Response, Vec<Instant>) {
    let times = RefCell::new(Vec::new());
    let calls = Cell::new(0usize);
    let script = &script;
    let resp = retry_with_backoff(policy, || {
        times.borrow_mut().push(Instant::now());
        let i = calls.get().min(script.len() - 1);
        calls.set(calls.get() + 1);
        let resp = script[i].clone();
        async move { resp }
    })
    .await;
    (resp, times.into_inner())
}

fn gaps(times: &[Instant]) -> Vec<Duration> {
    times.windows(2).map(|w| w[1] - w[0]).collect()
}

#[tokio::test(start_paused = true)]
async fn stops_after_max_attempts_and_returns_last_response() {
    let (resp, times) = run(&policy(4, Duration::from_secs(5)), vec![Response::new(503)]).await;
    assert_eq!(times.len(), 4);
    assert_eq!(resp.status, 503);
}

#[tokio::test(start_paused = true)]
async fn single_attempt_never_retries() {
    let (resp, times) = run(&policy(1, Duration::from_secs(5)), vec![Response::new(500)]).await;
    assert_eq!(times.len(), 1);
    assert_eq!(resp.status, 500);
}

#[tokio::test(start_paused = true)]
async fn success_is_returned_immediately() {
    let (resp, times) = run(&policy(5, Duration::from_secs(5)), vec![Response::new(200)]).await;
    assert_eq!(times.len(), 1);
    assert_eq!(resp.status, 200);
    assert!(times[0].elapsed() < SLACK);
}

#[tokio::test(start_paused = true)]
async fn client_errors_are_not_retried() {
    for status in [400, 401, 403, 404, 410, 422] {
        let (resp, times) = run(
            &policy(5, Duration::from_secs(5)),
            vec![Response::new(status)],
        )
        .await;
        assert_eq!(times.len(), 1, "status {status}");
        assert_eq!(resp.status, status);
    }
}

#[tokio::test(start_paused = true)]
async fn retryable_statuses_are_retried() {
    for status in [408, 409, 429, 500, 502, 503, 504, 529] {
        let (resp, times) = run(
            &policy(5, Duration::from_secs(5)),
            vec![Response::new(status), Response::new(200)],
        )
        .await;
        assert_eq!(times.len(), 2, "status {status}");
        assert_eq!(resp.status, 200);
    }
}

#[tokio::test(start_paused = true)]
async fn backoff_is_exponential_capped_and_jittered() {
    let cap = Duration::from_millis(500);
    let mut fourth_gaps = Vec::new();
    for _ in 0..24 {
        let (_, times) = run(&policy(8, cap), vec![Response::new(503)]).await;
        let gaps = gaps(&times);
        assert_eq!(gaps.len(), 7);
        for (k, gap) in gaps.iter().enumerate() {
            let bound = (Duration::from_millis(100) * 2u32.pow(k as u32 + 1)).min(cap);
            assert!(*gap <= bound + SLACK, "gap {k} = {gap:?} exceeds {bound:?}");
        }
        fourth_gaps.push(gaps[3]);
    }
    let max = fourth_gaps.iter().max().copied().unwrap_or_default();
    assert!(
        max > Duration::from_millis(250),
        "backoff does not grow: {max:?}"
    );
    let first = fourth_gaps[0];
    assert!(
        fourth_gaps
            .iter()
            .any(|g| g.abs_diff(first) > Duration::from_millis(5)),
        "no jitter: every fourth gap is {first:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn retry_after_seconds_is_honoured() {
    for status in [429, 503, 529] {
        let (resp, times) = run(
            &policy(3, Duration::from_secs(60)),
            vec![Response::with_retry_after(status, "3"), Response::new(200)],
        )
        .await;
        assert_eq!(resp.status, 200);
        let gap = gaps(&times)[0];
        assert!(
            gap >= Duration::from_secs(3),
            "status {status}: waited {gap:?}"
        );
        assert!(
            gap <= Duration::from_millis(3600),
            "status {status}: waited {gap:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn retry_after_http_date_is_honoured() {
    let when = SystemTime::now() + Duration::from_secs(10);
    let header = httpdate::fmt_http_date(when);
    let (resp, times) = run(
        &policy(3, Duration::from_secs(60)),
        vec![Response::with_retry_after(503, &header), Response::new(200)],
    )
    .await;
    assert_eq!(resp.status, 200);
    let gap = gaps(&times)[0];
    assert!(gap >= Duration::from_secs(8), "waited {gap:?}");
    assert!(gap <= Duration::from_millis(10_600), "waited {gap:?}");
}

#[tokio::test(start_paused = true)]
async fn retry_after_in_the_past_or_garbage_falls_back_to_backoff() {
    let past = httpdate::fmt_http_date(SystemTime::now() - Duration::from_secs(3600));
    for header in [past.as_str(), "soon", ""] {
        let (resp, times) = run(
            &policy(3, Duration::from_secs(5)),
            vec![Response::with_retry_after(429, header), Response::new(200)],
        )
        .await;
        assert_eq!(resp.status, 200);
        assert!(
            gaps(&times)[0] <= Duration::from_millis(200) + SLACK,
            "header {header:?}"
        );
    }
}
