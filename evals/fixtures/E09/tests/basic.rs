use e09::cache::Cache;
use e09::rate_limit::RateLimiter;
use e09::scheduler::Scheduler;
use std::time::Duration;

#[test]
fn cache_returns_fresh_values() {
    let mut cache = Cache::new(Duration::from_secs(60));
    cache.put("k", "v");
    assert_eq!(cache.get("k"), Some("v"));
    assert_eq!(cache.get("missing"), None);
}

#[test]
fn limiter_blocks_after_max() {
    let mut limiter = RateLimiter::new(2, Duration::from_secs(60));
    assert!(limiter.allow());
    assert!(limiter.allow());
    assert!(!limiter.allow());
}

#[test]
fn scheduler_runs_zero_delay_jobs() {
    let mut scheduler = Scheduler::new();
    scheduler.schedule("now", Duration::ZERO);
    scheduler.schedule("later", Duration::from_secs(3600));
    assert_eq!(scheduler.take_due(), vec!["now".to_string()]);
    assert_eq!(scheduler.pending(), 1);
}
