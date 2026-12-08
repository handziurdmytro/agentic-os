use std::time::{Duration, SystemTime};

#[derive(Debug)]
pub struct RateLimiter {
    max: u32,
    window: Duration,
    window_start: SystemTime,
    used: u32,
}

impl RateLimiter {
    pub fn new(max: u32, window: Duration) -> Self {
        RateLimiter {
            max,
            window,
            window_start: SystemTime::now(),
            used: 0,
        }
    }

    pub fn allow(&mut self) -> bool {
        let now = SystemTime::now();
        let elapsed = now.duration_since(self.window_start).unwrap_or_default();
        if elapsed >= self.window {
            self.window_start = now;
            self.used = 0;
        }
        if self.used < self.max {
            self.used += 1;
            true
        } else {
            false
        }
    }
}
