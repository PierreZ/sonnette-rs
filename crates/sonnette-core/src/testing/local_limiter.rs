use crate::{Duration, Limit, LocalLimiter, Quantity, Timestamp};

/// The contract of [`LocalLimiter`], for the limiters that `new_limiter`
/// creates.
///
/// `new_limiter` must return a limiter that has seen no call. From `start`,
/// the suite calls for each of `amounts` under every pair of `rates`, one
/// after the other, and lets each of `steps` pass between the calls.
/// `burst` gives the most that the limiter may admit at one instant under a
/// rate, rounded up; it is zero for a rate of zero.
///
/// Give it a rate of zero and a few others, amounts below and above the
/// bursts, and steps from very short to longer than a burst takes to build
/// up. All the times must be representable.
///
/// A limiter may admit less than its limit, so the suite does not ask that it
/// admits anything.
///
/// Source: `docs/design/api.md`, "Conformance suites";
/// `docs/design/invariants.md`, I5.
///
/// # Panics
///
/// When the implementation breaks the contract, or when `rates`, `amounts` or
/// `steps` is empty.
pub fn local_limiter<Q, I, L>(
    mut new_limiter: impl FnMut() -> L,
    start: I,
    rates: &[Q],
    amounts: &[Q],
    steps: &[I::Duration],
    burst: impl Fn(Q) -> Q,
) where
    Q: Quantity,
    I: Timestamp,
    L: LocalLimiter<Q, I>,
{
    assert!(
        !rates.is_empty() && !amounts.is_empty() && !steps.is_empty(),
        "the suite needs rates, amounts and steps"
    );
    assert_eq!(burst(Q::ZERO), Q::ZERO, "the burst of a rate of zero");
    for &n in amounts {
        for &first in rates {
            for &second in rates {
                let mut checked = Checked {
                    limiter: new_limiter(),
                    start,
                    now: start,
                    rate: Q::ZERO,
                    admissions: Admissions::new(&burst),
                };
                checked.call(start, n);
                for rate in [first, second] {
                    checked.set_rate(rate);
                    for &step in steps {
                        checked.calls(n);
                        checked.now = checked.now.saturating_add(step);
                    }
                    checked.calls(n);
                }
            }
        }
    }
}

/// How many times in a row the suite calls at one instant.
const CALLS: usize = 8;

/// A limiter beside the record of what it admitted.
struct Checked<Q, I, L, B> {
    limiter: L,
    start: I,
    /// The latest time given to the limiter.
    now: I,
    rate: Q,
    admissions: Admissions<Q, I, B>,
}

impl<Q: Quantity, I: Timestamp, L: LocalLimiter<Q, I>, B: Fn(Q) -> Q> Checked<Q, I, L, B> {
    fn set_rate(&mut self, rate: Q) {
        self.limiter.set_limit(self.now, Limit::Rate(rate));
        self.admissions.set_rate(self.now, rate);
        self.rate = rate;
    }

    /// Calls at the current time, then at one that went back, then at the
    /// time that the limiter names.
    fn calls(&mut self, n: Q) {
        let mut next = None;
        for _ in 0..CALLS {
            next = self.call(self.now, n);
            if next.is_some_and(|at| at > self.now) {
                break;
            }
        }
        self.call(self.start, n);
        let Some(at) = next.filter(|&at| at > self.now) else {
            return;
        };
        // One nanosecond less than the wait, or one tick of a coarser clock.
        let wait = at.saturating_duration_since(self.now).as_nanos();
        let before = <I::Duration as Duration>::from_nanos(wait - 1);
        self.now = self.now.saturating_add(before);
        assert!(
            self.call(self.now, n).is_none_or(|next| next > self.now),
            "{n:?} admitted at {:?}, before next_available said {at:?}",
            self.now
        );
        self.now = at;
        assert_eq!(
            self.call(at, n),
            Some(at),
            "{n:?} refused at the time that next_available gave"
        );
    }

    /// One call, with `now` as its time. Returns what `next_available` said.
    fn call(&mut self, now: I, n: Q) -> Option<I> {
        let next = self.limiter.next_available(now, n);
        let admitted = self.limiter.try_acquire(now, n);
        assert_eq!(
            admitted,
            next == Some(now),
            "try_acquire({now:?}, {n:?}) must agree with next_available, {next:?}"
        );
        if self.rate == Q::ZERO && n > Q::ZERO {
            assert_eq!(next, None, "a rate of zero must never admit");
        }
        if admitted {
            self.admissions.admit(self.now, n);
        } else {
            assert!(
                next.is_none_or(|at| at > self.now),
                "next_available({now:?}, {n:?}) is in the past: {next:?}"
            );
            assert_eq!(
                self.limiter.next_available(now, n),
                next,
                "a refused call must take nothing"
            );
        }
        next
    }
}

/// What a limiter admitted, checked against I5 at each admission.
///
/// Source: `docs/design/invariants.md`, I5.
pub(crate) struct Admissions<Q, I, B> {
    burst: B,
    entries: Vec<Entry<Q, I>>,
}

/// An admission, or a new limit with nothing admitted.
struct Entry<Q, I> {
    at: I,
    /// The rate from this entry on.
    rate: Q,
    admitted: Q,
}

impl<Q: Quantity, I: Timestamp, B: Fn(Q) -> Q> Admissions<Q, I, B> {
    pub(crate) fn new(burst: B) -> Self {
        Self {
            burst,
            entries: Vec::new(),
        }
    }

    pub(crate) fn set_rate(&mut self, at: I, rate: Q) {
        self.entries.push(Entry {
            at,
            rate,
            admitted: Q::ZERO,
        });
    }

    /// Records an admission. Panics when an interval that ends with it holds
    /// more than the largest burst in the interval plus the integral of the
    /// rate.
    pub(crate) fn admit(&mut self, at: I, n: Q) {
        const NANOS_PER_SEC: u128 = 1_000_000_000;
        let rate = self.entries.last().map_or(Q::ZERO, |entry| entry.rate);
        self.entries.push(Entry {
            at,
            rate,
            admitted: n,
        });
        // In units × nanoseconds, from the last entry back to the first.
        let (mut admitted, mut burst, mut arrived) = (0_u128, 0_u128, 0_u128);
        let mut end = at;
        for entry in self.entries.iter().rev() {
            let units = |amount: Q| u128::from(amount.to_units());
            let nanos = end.saturating_duration_since(entry.at).as_nanos();
            arrived = arrived.saturating_add(units(entry.rate).saturating_mul(nanos));
            admitted = admitted.saturating_add(units(entry.admitted) * NANOS_PER_SEC);
            burst = burst.max(units((self.burst)(entry.rate)) * NANOS_PER_SEC);
            end = entry.at;
            assert!(
                admitted <= burst.saturating_add(arrived),
                "from {end:?} to {at:?}, the limiter admitted more than one burst plus the rate"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::local_limiter;
    use crate::{Limit, LocalLimiter, Nanos, NanosDuration, TokenBucket};

    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        None,
        NewLimitFillsTheBucket,
        TimeThatGoesBackBringsTokens,
        RefusedCallTakesTokens,
        NamesATimeTooEarly,
        NamesATimeTooLate,
        AdmitsOneAtRateZero,
    }

    /// A token bucket that gets one thing wrong.
    struct Faulty {
        inner: TokenBucket<u64, Nanos>,
        fault: Fault,
        rate: u64,
        /// The time given to `inner`, and the last one given to this limiter.
        inner_now: u64,
        last: u64,
    }

    impl Faulty {
        fn inner_time(&self, now: Nanos) -> u64 {
            if self.fault == Fault::TimeThatGoesBackBringsTokens {
                self.inner_now + now.0.abs_diff(self.last)
            } else {
                now.0
            }
        }

        fn advance(&mut self, now: Nanos) -> Nanos {
            self.inner_now = self.inner_time(now);
            self.last = now.0;
            Nanos(self.inner_now)
        }
    }

    impl LocalLimiter<u64, Nanos> for Faulty {
        fn set_limit(&mut self, now: Nanos, limit: Limit<u64>) {
            let now = self.advance(now);
            if let Limit::Rate(rate) = limit {
                self.rate = rate;
            }
            if self.fault == Fault::NewLimitFillsTheBucket {
                self.inner = TokenBucket::default();
                self.inner.set_limit(Nanos(0), limit);
            }
            self.inner.set_limit(now, limit);
        }

        fn try_acquire(&mut self, now: Nanos, n: u64) -> bool {
            if self.fault == Fault::AdmitsOneAtRateZero && self.rate == 0 && n == 1 {
                return true;
            }
            let now = self.advance(now);
            let admitted = self.inner.try_acquire(now, n);
            if !admitted && self.fault == Fault::RefusedCallTakesTokens {
                while self.inner.try_acquire(now, 1) {}
            }
            admitted
        }

        fn next_available(&self, now: Nanos, n: u64) -> Option<Nanos> {
            if self.fault == Fault::AdmitsOneAtRateZero && self.rate == 0 && n == 1 {
                return Some(now);
            }
            let inner_now = self.inner_time(now);
            let at = self.inner.next_available(Nanos(inner_now), n)?.0;
            Some(Nanos(match self.fault {
                Fault::TimeThatGoesBackBringsTokens => now.0 + (at - inner_now),
                Fault::NamesATimeTooEarly if at > inner_now + 1_000 => at - 1_000,
                Fault::NamesATimeTooLate => at + u64::from(at > inner_now),
                _ => at,
            }))
        }
    }

    fn run(fault: Fault) {
        let new_limiter = || Faulty {
            inner: TokenBucket::default(),
            fault,
            rate: 0,
            inner_now: 0,
            last: 0,
        };
        local_limiter(
            new_limiter,
            Nanos::from_secs(1_000),
            &[0, 1, 10, 100],
            &[1, 7, 100],
            &[
                NanosDuration(1),
                NanosDuration::from_millis(130),
                NanosDuration::from_secs(3),
            ],
            |rate| rate,
        );
    }

    #[test]
    fn a_second_limiter_can_conform() {
        run(Fault::None);
    }

    /// Always no: safe, so within the contract.
    struct Closed;

    impl LocalLimiter<u64, Nanos> for Closed {
        fn set_limit(&mut self, _: Nanos, _: Limit<u64>) {}
        fn try_acquire(&mut self, _: Nanos, _: u64) -> bool {
            false
        }
        fn next_available(&self, _: Nanos, _: u64) -> Option<Nanos> {
            None
        }
    }

    #[test]
    fn a_limiter_that_admits_less_conforms() {
        local_limiter(
            || Closed,
            Nanos(0),
            &[0, 9],
            &[1],
            &[NanosDuration(1)],
            |rate| rate,
        );
    }

    #[test]
    #[should_panic(expected = "more than one burst plus the rate")]
    fn a_limiter_that_fills_up_on_a_new_limit_is_refused() {
        run(Fault::NewLimitFillsTheBucket);
    }

    #[test]
    #[should_panic(expected = "more than one burst plus the rate")]
    fn a_limiter_that_trusts_a_time_that_goes_back_is_refused() {
        run(Fault::TimeThatGoesBackBringsTokens);
    }

    #[test]
    #[should_panic(expected = "a refused call must take nothing")]
    fn a_limiter_that_takes_tokens_when_it_refuses_is_refused() {
        run(Fault::RefusedCallTakesTokens);
    }

    #[test]
    #[should_panic(expected = "refused at the time that next_available gave")]
    fn a_limiter_that_names_a_time_too_early_is_refused() {
        run(Fault::NamesATimeTooEarly);
    }

    #[test]
    #[should_panic(expected = "before next_available said")]
    fn a_limiter_that_names_a_time_too_late_is_refused() {
        run(Fault::NamesATimeTooLate);
    }

    #[test]
    #[should_panic(expected = "a rate of zero must never admit")]
    fn a_limiter_that_admits_at_rate_zero_is_refused() {
        run(Fault::AdmitsOneAtRateZero);
    }
}
