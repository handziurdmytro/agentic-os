use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aos_core::MicroUsd;
use serde::{Deserialize, Serialize};

pub const MIN_CLAMPED_MAX_TOKENS: u32 = 2_048;

const WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_CAP: MicroUsd = MicroUsd(5_000_000);
const DEFAULT_RPM: u32 = 30;
const VAR_SPEND: &str = "AOS_MAX_SPEND_USD";
const VAR_RPM: &str = "AOS_MAX_REQUESTS_PER_MINUTE";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SpendError {
    #[error("spend cap {} micro-USD exceeded: charged {}, requested {}", cap.0, spent.0, requested.0)]
    BudgetExceeded {
        cap: MicroUsd,
        spent: MicroUsd,
        requested: MicroUsd,
    },
    #[error(
        "rate limit of {max_per_minute} requests per minute reached; retry in {retry_after_ms} ms"
    )]
    RateLimited {
        max_per_minute: u32,
        retry_after_ms: u64,
    },
    #[error("invalid limit {var}: {reason}")]
    InvalidLimit {
        var: &'static str,
        reason: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpendLimit {
    pub cap: MicroUsd,
    pub max_requests_per_minute: u32,
}

impl SpendLimit {
    pub fn from_env() -> Result<Self, SpendError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SpendError> {
        let cap = match lookup(VAR_SPEND) {
            None => DEFAULT_CAP,
            Some(s) => parse_usd(&s)?,
        };
        let max_requests_per_minute = match lookup(VAR_RPM) {
            None => DEFAULT_RPM,
            Some(s) => match s.parse::<u32>() {
                Ok(n) if n > 0 && s.bytes().all(|b| b.is_ascii_digit()) => n,
                _ => {
                    return Err(SpendError::InvalidLimit {
                        var: VAR_RPM,
                        reason: "must be a positive integer",
                    });
                }
            },
        };
        Ok(Self {
            cap,
            max_requests_per_minute,
        })
    }
}

fn parse_usd(s: &str) -> Result<MicroUsd, SpendError> {
    let bad = |reason| SpendError::InvalidLimit {
        var: VAR_SPEND,
        reason,
    };
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if int.is_empty() || !int.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("must be decimal USD such as 5.00"));
    }
    if s.contains('.') && (frac.is_empty() || frac.len() > 6) {
        return Err(bad("must have 1 to 6 fractional digits"));
    }
    if !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("must be decimal USD such as 5.00"));
    }
    let whole = int.parse::<u64>().map_err(|_| bad("value out of range"))?;
    let mut frac_micro: u64 = 0;
    for i in 0..6 {
        let d = frac.as_bytes().get(i).map_or(0, |b| u64::from(b - b'0'));
        frac_micro = frac_micro * 10 + d;
    }
    let micro = whole
        .checked_mul(1_000_000)
        .and_then(|w| w.checked_add(frac_micro))
        .ok_or_else(|| bad("value out of range"))?;
    if micro == 0 {
        return Err(bad("must be greater than zero"));
    }
    Ok(MicroUsd(micro))
}

#[derive(Debug)]
struct AttemptState {
    id: u64,
    cap: u64,
    charged: u64,
    refused: bool,
}

#[derive(Debug)]
struct State {
    charged: u64,
    admitted: VecDeque<Instant>,
    attempt: Option<AttemptState>,
    next_attempt: u64,
}

impl State {
    fn admit(&mut self, amount: u64) -> Option<u64> {
        self.charged += amount;
        self.attempt.as_mut().map(|a| {
            a.charged += amount;
            a.id
        })
    }
}

#[derive(Debug)]
pub struct SpendLedger {
    limit: SpendLimit,
    state: Mutex<State>,
}

impl SpendLedger {
    pub fn new(limit: SpendLimit) -> SpendLedger {
        SpendLedger {
            limit,
            state: Mutex::new(State {
                charged: 0,
                admitted: VecDeque::new(),
                attempt: None,
                next_attempt: 0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn reserve(self: &Arc<Self>, worst_case: MicroUsd) -> Result<Reservation, SpendError> {
        self.reserve_at(worst_case, Instant::now(), true)
    }

    pub fn reserve_unmetered(
        self: &Arc<Self>,
        worst_case: MicroUsd,
    ) -> Result<Reservation, SpendError> {
        self.reserve_at(worst_case, Instant::now(), false)
    }

    fn reserve_at(
        self: &Arc<Self>,
        worst_case: MicroUsd,
        now: Instant,
        rate_counted: bool,
    ) -> Result<Reservation, SpendError> {
        let mut st = self.lock();
        if let Some(a) = st.attempt.as_mut()
            && a.charged
                .checked_add(worst_case.0)
                .is_none_or(|total| total > a.cap)
        {
            a.refused = true;
            return Err(SpendError::BudgetExceeded {
                cap: MicroUsd(a.cap),
                spent: MicroUsd(a.charged),
                requested: worst_case,
            });
        }
        let fits = st
            .charged
            .checked_add(worst_case.0)
            .is_some_and(|total| total <= self.limit.cap.0);
        if !fits {
            return Err(SpendError::BudgetExceeded {
                cap: self.limit.cap,
                spent: MicroUsd(st.charged),
                requested: worst_case,
            });
        }
        if !rate_counted {
            let scope = st.admit(worst_case.0);
            drop(st);
            return Ok(Reservation {
                ledger: Arc::clone(self),
                amount: worst_case,
                scope,
            });
        }
        while let Some(&oldest) = st.admitted.front() {
            if now.saturating_duration_since(oldest) >= WINDOW {
                st.admitted.pop_front();
            } else {
                break;
            }
        }
        let max = self.limit.max_requests_per_minute;
        if st.admitted.len() >= max as usize {
            let wait = st.admitted.front().map_or(WINDOW, |&oldest| {
                WINDOW.saturating_sub(now.saturating_duration_since(oldest))
            });
            let retry_after_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX).max(1);
            return Err(SpendError::RateLimited {
                max_per_minute: max,
                retry_after_ms,
            });
        }
        st.admitted.push_back(now);
        let scope = st.admit(worst_case.0);
        drop(st);
        Ok(Reservation {
            ledger: Arc::clone(self),
            amount: worst_case,
            scope,
        })
    }

    pub fn charged(&self) -> MicroUsd {
        MicroUsd(self.lock().charged)
    }

    pub fn remaining(&self) -> MicroUsd {
        MicroUsd(self.limit.cap.0.saturating_sub(self.lock().charged))
    }

    pub fn headroom(&self) -> MicroUsd {
        let st = self.lock();
        let request = self.limit.cap.0.saturating_sub(st.charged);
        let attempt = st
            .attempt
            .as_ref()
            .map_or(u64::MAX, |a| a.cap.saturating_sub(a.charged));
        MicroUsd(request.min(attempt))
    }

    pub fn limit(&self) -> SpendLimit {
        self.limit
    }

    pub fn begin_attempt(self: &Arc<Self>, cap: MicroUsd) -> AttemptScope {
        let mut st = self.lock();
        st.next_attempt += 1;
        let id = st.next_attempt;
        st.attempt = Some(AttemptState {
            id,
            cap: cap.0,
            charged: 0,
            refused: false,
        });
        drop(st);
        AttemptScope {
            ledger: Arc::clone(self),
            id,
            cap,
        }
    }
}

#[derive(Debug)]
pub struct AttemptScope {
    ledger: Arc<SpendLedger>,
    id: u64,
    cap: MicroUsd,
}

impl AttemptScope {
    pub fn cap(&self) -> MicroUsd {
        self.cap
    }

    pub fn charged(&self) -> MicroUsd {
        let st = self.ledger.lock();
        MicroUsd(
            st.attempt
                .as_ref()
                .filter(|a| a.id == self.id)
                .map_or(0, |a| a.charged),
        )
    }

    pub fn cap_refused(&self) -> bool {
        let st = self.ledger.lock();
        st.attempt
            .as_ref()
            .is_some_and(|a| a.id == self.id && a.refused)
    }
}

impl Drop for AttemptScope {
    fn drop(&mut self) {
        let mut st = self.ledger.lock();
        if st.attempt.as_ref().is_some_and(|a| a.id == self.id) {
            st.attempt = None;
        }
    }
}

#[derive(Debug)]
pub struct Reservation {
    ledger: Arc<SpendLedger>,
    amount: MicroUsd,
    scope: Option<u64>,
}

impl Reservation {
    pub fn amount(&self) -> MicroUsd {
        self.amount
    }

    pub fn settle(self, actual: MicroUsd) {
        let mut st = self.ledger.lock();
        st.charged = st
            .charged
            .saturating_sub(self.amount.0)
            .saturating_add(actual.0);
        if let (Some(id), Some(a)) = (self.scope, st.attempt.as_mut())
            && a.id == id
        {
            a.charged = a
                .charged
                .saturating_sub(self.amount.0)
                .saturating_add(actual.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limit(cap: u64, rpm: u32) -> SpendLimit {
        SpendLimit {
            cap: MicroUsd(cap),
            max_requests_per_minute: rpm,
        }
    }

    fn ledger(cap: u64, rpm: u32) -> Arc<SpendLedger> {
        Arc::new(SpendLedger::new(limit(cap, rpm)))
    }

    fn env(
        spend: Option<&'static str>,
        rpm: Option<&'static str>,
    ) -> Result<SpendLimit, SpendError> {
        SpendLimit::from_lookup(|n| match n {
            "AOS_MAX_SPEND_USD" => spend.map(String::from),
            "AOS_MAX_REQUESTS_PER_MINUTE" => rpm.map(String::from),
            _ => None,
        })
    }

    #[test]
    fn over_cap_reservation_rejected() {
        let l = ledger(100, 10);
        let _a = l.reserve(MicroUsd(60)).unwrap();
        let err = l.reserve(MicroUsd(41)).unwrap_err();
        assert_eq!(
            err,
            SpendError::BudgetExceeded {
                cap: MicroUsd(100),
                spent: MicroUsd(60),
                requested: MicroUsd(41)
            }
        );
        assert_eq!(l.charged(), MicroUsd(60));
        assert!(l.reserve(MicroUsd(40)).is_ok());
        assert_eq!(l.remaining(), MicroUsd(0));
    }

    #[test]
    fn settle_lowers_charge_to_actual() {
        let l = ledger(100, 10);
        let r = l.reserve(MicroUsd(80)).unwrap();
        assert_eq!(r.amount(), MicroUsd(80));
        r.settle(MicroUsd(30));
        assert_eq!(l.charged(), MicroUsd(30));
        let r = l.reserve(MicroUsd(10)).unwrap();
        r.settle(MicroUsd(200));
        assert_eq!(l.charged(), MicroUsd(230));
        assert_eq!(l.remaining(), MicroUsd(0));
    }

    #[test]
    fn dropped_reservation_stays_charged() {
        let l = ledger(100, 10);
        drop(l.reserve(MicroUsd(70)).unwrap());
        assert_eq!(l.charged(), MicroUsd(70));
        assert!(l.reserve(MicroUsd(31)).is_err());
    }

    #[test]
    fn concurrent_reservations_never_exceed_cap() {
        let l = ledger(1000, 10_000);
        let handles: Vec<_> = (0..32)
            .map(|_| {
                let l = Arc::clone(&l);
                std::thread::spawn(move || {
                    (0..10)
                        .filter_map(|_| l.reserve(MicroUsd(10)).ok())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let held: usize = handles.into_iter().map(|h| h.join().unwrap().len()).sum();
        assert_eq!(held, 100);
        assert_eq!(l.charged(), MicroUsd(1000));
    }

    #[test]
    fn rate_limit_trips_and_recovers() {
        let l = ledger(1_000_000, 2);
        let t0 = Instant::now();
        l.reserve_at(MicroUsd(1), t0, true).unwrap();
        l.reserve_at(MicroUsd(1), t0 + Duration::from_secs(10), true)
            .unwrap();
        let err = l
            .reserve_at(MicroUsd(1), t0 + Duration::from_secs(20), true)
            .unwrap_err();
        assert_eq!(
            err,
            SpendError::RateLimited {
                max_per_minute: 2,
                retry_after_ms: 40_000
            }
        );
        assert_eq!(l.charged(), MicroUsd(2));
        l.reserve_at(MicroUsd(1), t0 + Duration::from_secs(60), true)
            .unwrap();
    }

    #[test]
    fn unmetered_reservation_skips_rate_limit_but_not_cap() {
        let l = ledger(10, 1);
        l.reserve(MicroUsd(1)).unwrap();
        assert!(l.reserve(MicroUsd(1)).is_err());
        for _ in 0..5 {
            l.reserve_unmetered(MicroUsd(1))
                .unwrap()
                .settle(MicroUsd(1));
        }
        assert_eq!(l.charged(), MicroUsd(6));
        assert!(matches!(
            l.reserve_unmetered(MicroUsd(5)),
            Err(SpendError::BudgetExceeded { .. })
        ));
    }

    #[test]
    fn attempt_scope_caps_inside_and_settles_into_the_ledger() {
        let l = ledger(1000, 100);
        let scope = l.begin_attempt(MicroUsd(100));
        let r = l.reserve(MicroUsd(80)).unwrap();
        assert_eq!((scope.charged(), l.charged()), (MicroUsd(80), MicroUsd(80)));
        r.settle(MicroUsd(30));
        assert_eq!((scope.charged(), l.charged()), (MicroUsd(30), MicroUsd(30)));
        assert!(!scope.cap_refused());
        let err = l.reserve(MicroUsd(71)).unwrap_err();
        assert_eq!(
            err,
            SpendError::BudgetExceeded {
                cap: MicroUsd(100),
                spent: MicroUsd(30),
                requested: MicroUsd(71)
            }
        );
        assert!(scope.cap_refused());
        assert_eq!(l.charged(), MicroUsd(30));
        assert!(l.reserve(MicroUsd(70)).is_ok());
    }

    #[test]
    fn headroom_is_the_tighter_of_request_and_attempt() {
        let l = ledger(1000, 100);
        let _r = l.reserve(MicroUsd(300)).unwrap();
        assert_eq!(l.headroom(), MicroUsd(700));
        let scope = l.begin_attempt(MicroUsd(200));
        let _s = l.reserve(MicroUsd(50)).unwrap();
        assert_eq!(l.headroom(), MicroUsd(150));
        assert!(l.reserve(MicroUsd(151)).is_err());
        drop(scope);
        assert_eq!(l.headroom(), MicroUsd(650));
        let _t = l.begin_attempt(MicroUsd(5000));
        assert_eq!(l.headroom(), MicroUsd(650));
    }

    #[test]
    fn attempt_scope_ends_on_drop_and_parent_cap_still_holds() {
        let l = ledger(100, 100);
        let scope = l.begin_attempt(MicroUsd(500));
        assert!(matches!(
            l.reserve(MicroUsd(101)),
            Err(SpendError::BudgetExceeded {
                cap: MicroUsd(100),
                ..
            })
        ));
        assert!(!scope.cap_refused());
        l.reserve(MicroUsd(60)).unwrap().settle(MicroUsd(60));
        drop(scope);
        assert!(l.reserve(MicroUsd(40)).is_ok());
        assert!(l.reserve(MicroUsd(1)).is_err());
        assert_eq!(l.charged(), MicroUsd(100));
    }

    #[test]
    fn reservation_made_before_the_scope_does_not_count_in_it() {
        let l = ledger(1000, 100);
        let early = l.reserve(MicroUsd(50)).unwrap();
        let scope = l.begin_attempt(MicroUsd(100));
        early.settle(MicroUsd(10));
        assert_eq!(scope.charged(), MicroUsd(0));
        assert_eq!(l.charged(), MicroUsd(10));
    }

    #[test]
    fn env_defaults_to_five_dollars_and_30_rpm() {
        assert_eq!(env(None, None).unwrap(), limit(5_000_000, 30));
    }

    #[test]
    fn env_parses_decimal_usd() {
        for (s, v) in [("0.05", 50_000), ("12", 12_000_000), ("0.000001", 1)] {
            assert_eq!(env(Some(s), Some("7")).unwrap(), limit(v, 7), "{s}");
        }
    }

    #[test]
    fn env_rejects_invalid_and_zero() {
        for s in [
            "0",
            "0.00",
            "-1",
            "abc",
            "1.0000001",
            "1e3",
            " 5",
            "",
            "5.",
            ".5",
            "$5",
            "1_0",
            "99999999999999999999",
        ] {
            assert!(
                matches!(env(Some(s), None), Err(SpendError::InvalidLimit { .. })),
                "{s:?}"
            );
        }
        assert!(matches!(
            env(None, Some("0")),
            Err(SpendError::InvalidLimit { .. })
        ));
        assert!(env(None, Some("x")).is_err());
        assert!(env(None, Some("+5")).is_err());
    }

    #[test]
    fn spend_error_display_shows_amounts_only() {
        let e = SpendError::BudgetExceeded {
            cap: MicroUsd(100),
            spent: MicroUsd(60),
            requested: MicroUsd(41),
        };
        let s = e.to_string();
        assert!(s.contains("100") && s.contains("60") && s.contains("41"));
        assert!(!s.contains('$'));
    }
}
