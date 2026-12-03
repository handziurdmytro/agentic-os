use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Error;

/// Invariant: `base_delay <= max_delay` is expected; the delay for retry `attempt` never exceeds
/// `max_delay` unless the server asks for more and that request is within `max_retry_after`.
/// (test: src/retry.rs::tests::full_jitter_bounded_by_exponential_cap, src/retry.rs::tests::retry_after_above_cap_stops)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryPolicy {
    /// Retries allowed after the first attempt. (test: src/retry.rs::tests::max_retries_respected)
    pub max_retries: u32,
    /// Jitter window of retry 0; doubles per retry.
    pub base_delay: Duration,
    /// Cap on the jitter window.
    pub max_delay: Duration,
    /// A server `retry-after` above this makes the error terminal for this policy.
    /// (test: src/retry.rs::tests::retry_after_above_cap_stops)
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 2,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
            max_retry_after: Duration::from_secs(60),
        }
    }
}

impl RetryPolicy {
    /// `attempt` is 0-based. None when the error is not retryable, `attempt >= max_retries`, or
    /// the server's `retry-after` exceeds `max_retry_after`.
    /// (test: src/retry.rs::tests::non_retryable_error_stops, src/retry.rs::tests::max_retries_respected, src/retry.rs::tests::retry_after_above_cap_stops)
    /// A server `retry-after` is used verbatim. (test: src/retry.rs::tests::server_retry_after_honored)
    /// Otherwise the delay is full jitter, uniform in `[0, min(max_delay, base_delay * 2^attempt)]`.
    /// (test: src/retry.rs::tests::full_jitter_bounded_by_exponential_cap)
    pub fn next_delay(
        &self,
        attempt: u32,
        err: &Error,
        rng: &mut fastrand::Rng,
    ) -> Option<Duration> {
        if !err.is_retryable() || attempt >= self.max_retries {
            return None;
        }
        if let Some(server) = server_retry_after(err) {
            return (server <= self.max_retry_after).then_some(server);
        }
        let window = 1u32
            .checked_shl(attempt)
            .and_then(|mult| self.base_delay.checked_mul(mult))
            .unwrap_or(self.max_delay)
            .min(self.max_delay);
        let window_nanos = u64::try_from(window.as_nanos()).unwrap_or(u64::MAX);
        Some(Duration::from_nanos(rng.u64(0..=window_nanos)))
    }
}

fn server_retry_after(err: &Error) -> Option<Duration> {
    match err {
        Error::Api(e) => e.retry_after,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_error::{ResponseMeta, api_error};

    fn rate_limited(retry_after: Option<Duration>) -> Error {
        api_error(
            Some(429),
            br#"{"type":"error","error":{"type":"rate_limit_error","message":"slow"}}"#,
            ResponseMeta {
                request_id: None,
                retry_after,
                should_retry: None,
            },
        )
    }

    fn invalid_request() -> Error {
        api_error(
            Some(400),
            br#"{"type":"error","error":{"type":"invalid_request_error","message":"bad"}}"#,
            ResponseMeta::default(),
        )
    }

    /// Full jitter spreads across the window, not a fixed value at the cap.
    #[test]
    fn full_jitter_bounded_by_exponential_cap() {
        let policy = RetryPolicy {
            max_retries: 10,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
            max_retry_after: Duration::from_secs(60),
        };
        let err = rate_limited(None);
        let mut rng = fastrand::Rng::with_seed(7);
        for attempt in 0..10u32 {
            let cap = Duration::from_millis(500)
                .checked_mul(1u32 << attempt.min(20))
                .unwrap_or(Duration::MAX)
                .min(Duration::from_secs(30));
            let mut max_seen = Duration::ZERO;
            for _ in 0..500 {
                let d = policy
                    .next_delay(attempt, &err, &mut rng)
                    .expect("retryable error within max_retries must yield a delay");
                assert!(d <= cap, "attempt {attempt}: {d:?} exceeds cap {cap:?}");
                max_seen = max_seen.max(d);
            }
            assert!(
                max_seen > cap / 2,
                "attempt {attempt}: no spread, max {max_seen:?}"
            );
        }
    }

    #[test]
    fn server_retry_after_honored() {
        let policy = RetryPolicy::default();
        let err = rate_limited(Some(Duration::from_secs(3)));
        let mut rng = fastrand::Rng::with_seed(1);
        assert_eq!(
            policy.next_delay(0, &err, &mut rng),
            Some(Duration::from_secs(3))
        );
        assert_eq!(
            policy.next_delay(1, &err, &mut rng),
            Some(Duration::from_secs(3))
        );
    }

    #[test]
    fn retry_after_above_cap_stops() {
        let policy = RetryPolicy::default();
        let mut rng = fastrand::Rng::with_seed(1);
        let over = rate_limited(Some(Duration::from_secs(61)));
        assert_eq!(policy.next_delay(0, &over, &mut rng), None);
        let at_cap = rate_limited(Some(Duration::from_secs(60)));
        assert_eq!(
            policy.next_delay(0, &at_cap, &mut rng),
            Some(Duration::from_secs(60))
        );
    }

    #[test]
    fn max_retries_respected() {
        let policy = RetryPolicy::default();
        assert_eq!(policy.max_retries, 2);
        let err = rate_limited(None);
        let mut rng = fastrand::Rng::with_seed(1);
        assert!(policy.next_delay(0, &err, &mut rng).is_some());
        assert!(policy.next_delay(1, &err, &mut rng).is_some());
        assert_eq!(policy.next_delay(2, &err, &mut rng), None);
        assert_eq!(policy.next_delay(u32::MAX, &err, &mut rng), None);
    }

    #[test]
    fn non_retryable_error_stops() {
        let policy = RetryPolicy::default();
        let mut rng = fastrand::Rng::with_seed(1);
        assert_eq!(policy.next_delay(0, &invalid_request(), &mut rng), None);
        assert_eq!(
            policy.next_delay(0, &Error::InvalidRequest("x".into()), &mut rng),
            None
        );
    }

    #[test]
    fn seeded_rng_is_deterministic() {
        let policy = RetryPolicy::default();
        let err = rate_limited(None);
        let run = |seed: u64| -> Vec<Option<Duration>> {
            let mut rng = fastrand::Rng::with_seed(seed);
            (0..policy.max_retries + 1)
                .map(|a| policy.next_delay(a, &err, &mut rng))
                .collect()
        };
        assert_eq!(run(42), run(42));
        assert_ne!(run(42), run(43));
    }
}
