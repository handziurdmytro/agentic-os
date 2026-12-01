use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aos_core::MicroUsd;
use serde::{Deserialize, Serialize};

const WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_CAP: MicroUsd = MicroUsd(5_000_000);
const DEFAULT_RPM: u32 = 30;
const VAR_SPEND: &str = "AOS_MAX_SPEND_USD";
const VAR_RPM: &str = "AOS_MAX_REQUESTS_PER_MINUTE";

/// Display shows micro-USD numbers only
/// (test: src/spend.rs::tests::spend_error_display_shows_amounts_only).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SpendError {
    #[error("spend cap {} micro-USD exceeded: charged {}, requested {}", cap.0, spent.0, requested.0)]
    BudgetExceeded {
        cap: MicroUsd,
        spent: MicroUsd,
        requested: MicroUsd,
    },
    /// Sliding 60 s window (test: src/spend.rs::tests::rate_limit_trips_and_recovers);
    /// `retry_after_ms` is at least 1 (unchecked).
    #[error(
        "rate limit of {max_per_minute} requests per minute reached; retry in {retry_after_ms} ms"
    )]
    RateLimited {
        max_per_minute: u32,
        retry_after_ms: u64,
    },
    /// Unparsable, zero or overflowing (test: src/spend.rs::tests::env_rejects_invalid_and_zero).
    #[error("invalid limit {var}: {reason}")]
    InvalidLimit {
        var: &'static str,
        reason: &'static str,
    },
}

/// `cap > 0` and `max_requests_per_minute > 0`; there is no unlimited value
/// (test: src/spend.rs::tests::env_rejects_invalid_and_zero).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpendLimit {
    pub cap: MicroUsd,
    pub max_requests_per_minute: u32,
}

impl SpendLimit {
    pub fn from_env() -> Result<Self, SpendError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Absent settings default to $5.00 and 30 requests/minute
    /// (test: src/spend.rs::tests::env_defaults_to_five_dollars_and_30_rpm).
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
struct State {
    /// Settled spend plus every outstanding reservation.
    charged: u64,
    admitted: VecDeque<Instant>,
}

/// Used as `Arc<SpendLedger>`. `reserve` never admits a reservation that would take `charged` past
/// the cap
/// (test: src/spend.rs::tests::over_cap_reservation_rejected, src/spend.rs::tests::concurrent_reservations_never_exceed_cap);
/// only `settle` with an actual
/// above its reservation can exceed it, because that money is already spent
/// (test: src/spend.rs::tests::settle_lowers_charge_to_actual).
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
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A refused call changes no state
    /// (test: src/spend.rs::tests::over_cap_reservation_rejected, src/spend.rs::tests::rate_limit_trips_and_recovers).
    /// The cap is checked before the rate limit, so a budget refusal consumes no rate slot (unchecked).
    pub fn reserve(self: &Arc<Self>, worst_case: MicroUsd) -> Result<Reservation, SpendError> {
        self.reserve_at(worst_case, Instant::now())
    }

    fn reserve_at(
        self: &Arc<Self>,
        worst_case: MicroUsd,
        now: Instant,
    ) -> Result<Reservation, SpendError> {
        let mut st = self.lock();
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
        st.charged += worst_case.0;
        drop(st);
        Ok(Reservation {
            ledger: Arc::clone(self),
            amount: worst_case,
        })
    }

    /// Settled spend plus every outstanding reservation
    /// (test: src/spend.rs::tests::over_cap_reservation_rejected, src/spend.rs::tests::settle_lowers_charge_to_actual).
    pub fn charged(&self) -> MicroUsd {
        MicroUsd(self.lock().charged)
    }

    /// Saturates at zero (test: src/spend.rs::tests::settle_lowers_charge_to_actual).
    pub fn remaining(&self) -> MicroUsd {
        MicroUsd(self.limit.cap.0.saturating_sub(self.lock().charged))
    }

    pub fn limit(&self) -> SpendLimit {
        self.limit
    }
}

/// Hazard: dropping a `Reservation` without `settle` keeps the full reserved amount charged
/// (test: src/spend.rs::tests::dropped_reservation_stays_charged).
#[derive(Debug)]
pub struct Reservation {
    ledger: Arc<SpendLedger>,
    amount: MicroUsd,
}

impl Reservation {
    pub fn amount(&self) -> MicroUsd {
        self.amount
    }

    /// An `actual` above the reservation is charged in full, even past the cap
    /// (test: src/spend.rs::tests::settle_lowers_charge_to_actual).
    pub fn settle(self, actual: MicroUsd) {
        let mut st = self.ledger.lock();
        st.charged = st
            .charged
            .saturating_sub(self.amount.0)
            .saturating_add(actual.0);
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
        l.reserve_at(MicroUsd(1), t0).unwrap();
        l.reserve_at(MicroUsd(1), t0 + Duration::from_secs(10))
            .unwrap();
        let err = l
            .reserve_at(MicroUsd(1), t0 + Duration::from_secs(20))
            .unwrap_err();
        assert_eq!(
            err,
            SpendError::RateLimited {
                max_per_minute: 2,
                retry_after_ms: 40_000
            }
        );
        assert_eq!(l.charged(), MicroUsd(2));
        l.reserve_at(MicroUsd(1), t0 + Duration::from_secs(60))
            .unwrap();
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
