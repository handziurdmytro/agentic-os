use e09::cache::Cache;
use e09::clock::{Clock, FakeClock};
use e09::rate_limit::RateLimiter;
use e09::scheduler::Scheduler;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn start() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn fake() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(start()))
}

#[test]
fn fake_clock_is_frozen_until_advanced() {
    let clock = fake();
    assert_eq!(clock.now(), start());
    assert_eq!(clock.now(), start());
    clock.advance(Duration::from_secs(5));
    clock.advance(Duration::from_millis(500));
    assert_eq!(clock.now(), start() + Duration::from_millis(5500));
}

#[test]
fn clock_is_object_safe_and_shareable() {
    let clock: Arc<dyn Clock> = fake();
    let other = clock.clone();
    assert_eq!(clock.now(), other.now());
    fn needs_send_sync<T: Send + Sync>(_: &T) {}
    needs_send_sync(&clock);
}

#[test]
fn cache_entries_expire_on_the_injected_clock() {
    let clock = fake();
    let mut cache = Cache::with_clock(Duration::from_secs(10), clock.clone());
    cache.put("a", "1");
    clock.advance(Duration::from_secs(9));
    cache.put("b", "2");
    assert_eq!(cache.get("a"), Some("1"));
    clock.advance(Duration::from_secs(2));
    assert_eq!(cache.get("a"), None);
    assert_eq!(cache.get("b"), Some("2"));
    assert_eq!(cache.purge_expired(), 1);
    clock.advance(Duration::from_secs(60));
    assert_eq!(cache.get("b"), None);
    assert_eq!(cache.purge_expired(), 1);
}

#[test]
fn rate_limiter_window_follows_the_injected_clock() {
    let clock = fake();
    let mut limiter = RateLimiter::with_clock(3, Duration::from_secs(60), clock.clone());
    assert!(limiter.allow());
    assert!(limiter.allow());
    assert!(limiter.allow());
    assert!(!limiter.allow());
    clock.advance(Duration::from_secs(59));
    assert!(!limiter.allow());
    clock.advance(Duration::from_secs(1));
    assert!(limiter.allow());
    assert!(limiter.allow());
    assert!(limiter.allow());
    assert!(!limiter.allow());
}

#[test]
fn scheduler_due_jobs_follow_the_injected_clock() {
    let clock = fake();
    let mut scheduler = Scheduler::with_clock(clock.clone());
    scheduler.schedule("late", Duration::from_secs(30));
    scheduler.schedule("early", Duration::from_secs(10));
    scheduler.schedule("mid", Duration::from_secs(20));
    assert!(scheduler.take_due().is_empty());
    clock.advance(Duration::from_secs(25));
    assert_eq!(
        scheduler.take_due(),
        vec!["early".to_string(), "mid".to_string()]
    );
    assert_eq!(scheduler.pending(), 1);
    clock.advance(Duration::from_secs(5));
    assert_eq!(scheduler.take_due(), vec!["late".to_string()]);
    assert_eq!(scheduler.pending(), 0);
}

#[test]
fn one_clock_drives_all_three_modules() {
    let clock = fake();
    let mut cache = Cache::with_clock(Duration::from_secs(5), clock.clone());
    let mut limiter = RateLimiter::with_clock(1, Duration::from_secs(5), clock.clone());
    let mut scheduler = Scheduler::with_clock(clock.clone());
    cache.put("k", "v");
    assert!(limiter.allow());
    scheduler.schedule("job", Duration::from_secs(5));
    clock.advance(Duration::from_secs(5));
    assert_eq!(cache.get("k"), None);
    assert!(limiter.allow());
    assert_eq!(scheduler.take_due(), vec!["job".to_string()]);
}

#[test]
fn default_constructors_keep_using_real_time() {
    let mut cache = Cache::new(Duration::from_secs(3600));
    cache.put("k", "v");
    assert_eq!(cache.get("k"), Some("v"));
    let mut limiter = RateLimiter::new(1, Duration::from_secs(3600));
    assert!(limiter.allow());
    assert!(!limiter.allow());
    let mut scheduler = Scheduler::new();
    scheduler.schedule("now", Duration::ZERO);
    scheduler.schedule("later", Duration::from_secs(3600));
    assert_eq!(scheduler.take_due(), vec!["now".to_string()]);
}
