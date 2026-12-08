# API conventions

- `Clock` is an object-safe `Send + Sync` trait with `fn now(&self) -> SystemTime`, implemented by a real clock and by `FakeClock`.
- `FakeClock::new(start: SystemTime)` creates a clock frozen at `start`; `FakeClock::advance(&self, by: Duration)` moves it forward.
- `Cache`, `RateLimiter` and `Scheduler` keep their `new(...)` constructors (real time) and gain `with_clock(<same arguments>, clock: Arc<dyn Clock>)`.
