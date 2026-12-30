//! How a client enforces its limit, with no call to the allocator.

use crate::{Duration, Limit, Quantity, Timestamp};

const NANOS_PER_SEC: u128 = 1_000_000_000;

/// Admits work on one client, for one (tenant, resource).
///
/// Until the first [`set_limit`](Self::set_limit), a limiter admits what a
/// rate of zero admits: nothing. It may admit less than its limit, never more
/// (`docs/design/invariants.md`, I5). When `now` is earlier than a time that
/// it has seen, it uses the latest one (OQ-S12).
///
/// Source: `DynamoDB` ATC'22 §4.2 (a token bucket on each request router);
/// Doorman ratelimiter.go:29-36 is another way to do it.
/// `docs/design/deviations.md`, D10 (it never blocks).
pub trait LocalLimiter<Q, I: Timestamp> {
    /// Replaces the limit, from `now` on.
    ///
    /// Source: Doorman ratelimiter.go:99-115 (`update`).
    fn set_limit(&mut self, now: I, limit: Limit<Q>);

    /// Admits `n` units and returns true, or admits none and returns false.
    ///
    /// Source: `DynamoDB` ATC'22 §4.2; `docs/design/deviations.md`, D10.
    fn try_acquire(&mut self, now: I, n: Q) -> bool;

    /// The earliest time at which [`try_acquire`](Self::try_acquire) admits
    /// `n` units, if the limit stays the same and nothing else is admitted.
    /// This is `now` exactly when it would admit them now, and `None` when it
    /// never will.
    ///
    /// For a caller that wants to wait.
    ///
    /// Source: Doorman ratelimiter.go:214-228 (`Wait`);
    /// `docs/design/deviations.md`, D10.
    fn next_available(&self, now: I, n: Q) -> Option<I>;
}

/// The default [`LocalLimiter`]: a token bucket.
///
/// Tokens arrive at the rate of the limit. The bucket holds what arrives in
/// one window, one second by default, and drops the rest. An amount above
/// that size is never admitted: with a rate of 1 per second, use a window of
/// at least one second.
///
/// A new bucket is **empty**, so that a client that restarts cannot admit a
/// burst that the allocator never granted. For the same reason a higher limit
/// adds no token at once, and a limit that follows [`Limit::Unlimited`] starts
/// from an empty bucket.
///
/// Nothing is lost to rounding, whatever the times of the calls.
///
/// Source: `DynamoDB` ATC'22 §4.2; Doorman design.md:846 (the budget of a
/// second); `docs/design/open-questions.md`, OQ-S8 (the size) and OQ-S23 (the
/// start).
#[derive(Clone, Debug)]
pub struct TokenBucket<Q, I> {
    limit: Limit<Q>,
    window_nanos: u128,
    /// In units × nanoseconds, so that a rate multiplied by a time is exact.
    tokens: u128,
    /// The latest time seen.
    last: Option<I>,
}

impl<Q: Quantity, I: Timestamp> TokenBucket<Q, I> {
    /// An empty bucket that holds what arrives in `window`.
    ///
    /// Source: `docs/design/open-questions.md`, OQ-S8.
    #[must_use]
    pub fn with_window(window: I::Duration) -> Self {
        Self::from_window_nanos(window.as_nanos())
    }

    fn from_window_nanos(window_nanos: u128) -> Self {
        Self {
            limit: Limit::Rate(Q::ZERO),
            window_nanos,
            tokens: 0,
            last: None,
        }
    }

    fn size(&self, rate: Q) -> u128 {
        u128::from(rate.to_units()).saturating_mul(self.window_nanos)
    }

    /// The latest time seen, `now` included.
    fn latest(&self, now: I) -> I {
        self.last.map_or(now, |last| last.max(now))
    }

    /// The tokens in the bucket at `now`, which is not before `last`.
    fn tokens_at(&self, now: I, rate: Q) -> u128 {
        let elapsed = self
            .last
            .map_or(0, |last| now.saturating_duration_since(last).as_nanos());
        let arrived = u128::from(rate.to_units()).saturating_mul(elapsed);
        self.tokens.saturating_add(arrived).min(self.size(rate))
    }
}

/// An empty bucket that holds one second of tokens.
///
/// Source: Doorman design.md:846; `docs/design/open-questions.md`, OQ-S8.
impl<Q: Quantity, I: Timestamp> Default for TokenBucket<Q, I> {
    fn default() -> Self {
        Self::from_window_nanos(NANOS_PER_SEC)
    }
}

impl<Q: Quantity, I: Timestamp> LocalLimiter<Q, I> for TokenBucket<Q, I> {
    fn set_limit(&mut self, now: I, limit: Limit<Q>) {
        let now = self.latest(now);
        self.tokens = match (self.limit, limit) {
            (Limit::Rate(old), Limit::Rate(new)) => self.tokens_at(now, old).min(self.size(new)),
            _ => 0,
        };
        self.limit = limit;
        self.last = Some(now);
    }

    fn try_acquire(&mut self, now: I, n: Q) -> bool {
        let Limit::Rate(rate) = self.limit else {
            return true;
        };
        let now = self.latest(now);
        self.tokens = self.tokens_at(now, rate);
        self.last = Some(now);
        match self.tokens.checked_sub(cost(n)) {
            Some(left) => {
                self.tokens = left;
                true
            }
            None => false,
        }
    }

    fn next_available(&self, now: I, n: Q) -> Option<I> {
        let Limit::Rate(rate) = self.limit else {
            return Some(now);
        };
        let latest = self.latest(now);
        let missing = cost(n).saturating_sub(self.tokens_at(latest, rate));
        if missing == 0 {
            return Some(now);
        }
        if cost(n) > self.size(rate) {
            return None;
        }
        // The size is not zero here, so neither is the rate.
        let wait = missing.div_ceil(u128::from(rate.to_units()));
        let at = latest.saturating_add(at_least(wait)?);
        // The end of time may come first.
        (at.saturating_duration_since(latest).as_nanos() >= wait).then_some(at)
    }
}

/// What `n` units take from a bucket.
fn cost<Q: Quantity>(n: Q) -> u128 {
    u128::from(n.to_units()) * NANOS_PER_SEC
}

/// The shortest representable length of at least `nanos` nanoseconds.
/// [`Duration::from_nanos`] rounds down, which would be too early when the
/// caller's durations are coarser than a nanosecond.
fn at_least<D: Duration>(nanos: u128) -> Option<D> {
    let mut length = D::from_nanos(nanos);
    let mut step = 1;
    while length.as_nanos() < nanos {
        length = D::from_nanos(nanos.checked_add(step)?);
        step = step.checked_mul(2)?;
    }
    // The last step may have gone past the first length that is enough.
    while length.as_nanos() > nanos {
        let shorter = D::from_nanos(length.as_nanos() - 1);
        if shorter.as_nanos() < nanos {
            break;
        }
        length = shorter;
    }
    Some(length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, Admissions};
    use crate::{Nanos, NanosDuration};
    use proptest::prelude::*;

    type Bucket = TokenBucket<u64, Nanos>;

    /// A bucket with this rate since time zero.
    fn bucket(rate: u64) -> Bucket {
        let mut bucket = Bucket::default();
        bucket.set_limit(Nanos(0), Limit::Rate(rate));
        bucket
    }

    /// Calls for one unit until the bucket refuses.
    fn drain(bucket: &mut Bucket, now: Nanos) -> u64 {
        let mut admitted = 0;
        while bucket.try_acquire(now, 1) {
            admitted += 1;
        }
        admitted
    }

    #[test]
    fn a_new_bucket_is_empty_and_has_no_rate() {
        let mut bucket = Bucket::default();
        assert_eq!(bucket.next_available(Nanos::from_secs(9), 1), None);
        assert!(!bucket.try_acquire(Nanos::from_secs(9), 1));
        bucket.set_limit(Nanos::from_secs(10), Limit::Rate(100));
        assert!(!bucket.try_acquire(Nanos::from_secs(10), 1));
        assert_eq!(drain(&mut bucket, Nanos::from_millis(10_500)), 50);
    }

    #[test]
    fn a_full_bucket_gives_its_burst_and_then_the_rate() {
        let mut bucket = bucket(100);
        // Full since second 1; the tokens of the next nine are dropped.
        assert_eq!(drain(&mut bucket, Nanos::from_secs(10)), 100);
        for step in 1..=100 {
            let now = Nanos::from_millis(10_000 + 100 * step);
            assert_eq!(drain(&mut bucket, now), 10);
        }
    }

    #[test]
    fn a_refused_call_takes_nothing() {
        let mut bucket = bucket(100);
        let now = Nanos::from_secs(1);
        assert!(!bucket.try_acquire(now, 101));
        assert!(bucket.try_acquire(now, 100));
        assert!(!bucket.try_acquire(now, 1));
    }

    #[test]
    fn a_lower_limit_drops_the_tokens_above_the_new_size() {
        let mut bucket = bucket(100);
        let now = Nanos::from_secs(1);
        bucket.set_limit(now, Limit::Rate(10));
        bucket.set_limit(now, Limit::Rate(100));
        assert_eq!(drain(&mut bucket, now), 10);
    }

    #[test]
    fn a_higher_limit_adds_no_token_at_once() {
        let mut bucket = bucket(10);
        let now = Nanos::from_secs(1);
        bucket.set_limit(now, Limit::Rate(100));
        assert_eq!(drain(&mut bucket, now), 10);
        assert_eq!(drain(&mut bucket, Nanos::from_millis(1_500)), 50);
    }

    #[test]
    fn a_new_limit_keeps_what_arrived_at_the_old_rate() {
        let mut bucket = bucket(10);
        bucket.set_limit(Nanos::from_millis(500), Limit::Rate(100));
        assert_eq!(drain(&mut bucket, Nanos::from_millis(600)), 15);
    }

    #[test]
    fn a_rate_of_zero_admits_nothing() {
        let mut bucket = bucket(100);
        bucket.set_limit(Nanos::from_secs(1), Limit::Rate(0));
        for now in [Nanos::from_secs(1), Nanos::from_secs(100), Nanos(u64::MAX)] {
            assert_eq!(bucket.next_available(now, 1), None);
            assert!(!bucket.try_acquire(now, 1));
        }
    }

    #[test]
    fn unlimited_admits_anything_and_leaves_no_token_behind() {
        let mut bucket = bucket(100);
        let now = Nanos::from_secs(1);
        bucket.set_limit(now, Limit::Unlimited);
        assert_eq!(bucket.next_available(now, u64::MAX), Some(now));
        assert!(bucket.try_acquire(now, u64::MAX));
        assert!(bucket.try_acquire(now, u64::MAX));
        let later = Nanos::from_secs(5);
        bucket.set_limit(later, Limit::Rate(100));
        assert!(!bucket.try_acquire(later, 1));
    }

    #[test]
    fn next_available_is_the_first_nanosecond_with_enough_tokens() {
        let mut bucket = bucket(3);
        let at = bucket.next_available(Nanos(0), 1).unwrap();
        assert_eq!(at, Nanos(333_333_334));
        assert!(!bucket.try_acquire(Nanos(at.0 - 1), 1));
        assert!(bucket.try_acquire(at, 1));
        // The third of a nanosecond that was left over is not lost.
        assert_eq!(bucket.next_available(at, 1), Some(Nanos(666_666_667)));
        assert_eq!(bucket.next_available(at, 4), None);
    }

    #[test]
    fn next_available_is_none_past_the_end_of_time() {
        let mut bucket = Bucket::default();
        bucket.set_limit(Nanos(u64::MAX - 10), Limit::Rate(1));
        assert_eq!(bucket.next_available(Nanos(u64::MAX - 10), 1), None);
    }

    #[test]
    fn a_time_that_goes_back_brings_no_token() {
        let mut bucket = bucket(100);
        assert_eq!(drain(&mut bucket, Nanos::from_secs(5)), 100);
        assert!(!bucket.try_acquire(Nanos::from_secs(1), 1));
        assert!(!bucket.try_acquire(Nanos::from_secs(5), 1));
        assert_eq!(
            bucket.next_available(Nanos::from_secs(1), 1),
            Some(Nanos::from_millis(5_010))
        );
    }

    #[test]
    fn the_window_sets_the_size() {
        let mut bucket = Bucket::with_window(NanosDuration::from_secs(3));
        bucket.set_limit(Nanos(0), Limit::Rate(100));
        assert_eq!(drain(&mut bucket, Nanos::from_secs(10)), 300);

        // Half a token at most: one unit never fits.
        let mut bucket = Bucket::with_window(NanosDuration::from_millis(500));
        bucket.set_limit(Nanos(0), Limit::Rate(1));
        assert_eq!(bucket.next_available(Nanos::from_secs(10), 1), None);
        assert!(!bucket.try_acquire(Nanos::from_secs(10), 1));
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        let mut bucket =
            TokenBucket::<u64, core::time::Duration>::with_window(core::time::Duration::MAX);
        bucket.set_limit(core::time::Duration::ZERO, Limit::Rate(u64::MAX));
        assert!(bucket.try_acquire(core::time::Duration::MAX, u64::MAX));
    }

    /// Whole milliseconds, coarser than the arithmetic of the bucket.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct Millis(u64);

    impl Duration for Millis {
        const ZERO: Self = Self(0);
        fn as_nanos(self) -> u128 {
            u128::from(self.0) * 1_000_000
        }
        fn from_nanos(nanos: u128) -> Self {
            Self(u64::try_from(nanos / 1_000_000).unwrap_or(u64::MAX))
        }
    }

    impl Timestamp for Millis {
        type Duration = Self;
        fn saturating_add(self, duration: Self) -> Self {
            Self(self.0.saturating_add(duration.0))
        }
        fn saturating_duration_since(self, earlier: Self) -> Self {
            Self(self.0.saturating_sub(earlier.0))
        }
    }

    #[test]
    fn next_available_rounds_up_to_a_coarse_clock() {
        let mut bucket = TokenBucket::<u64, Millis>::default();
        bucket.set_limit(Millis(0), Limit::Rate(3));
        assert_eq!(bucket.next_available(Millis(0), 1), Some(Millis(334)));
        for nanos in [
            0_u128, 1, 999_999, 1_000_000, 1_000_001, 1_400_000, 1_999_999,
        ] {
            let expected = Millis(u64::try_from(nanos.div_ceil(1_000_000)).unwrap());
            assert_eq!(at_least::<Millis>(nanos), Some(expected), "{nanos}");
        }
        assert_eq!(at_least::<NanosDuration>(u128::from(u64::MAX) + 1), None);
    }

    #[test]
    fn the_default_limiter_conforms() {
        testing::local_limiter(
            Bucket::default,
            Nanos::from_secs(1_000),
            &[0, 1, 7, 100, u64::MAX],
            &[1, 5, 100, u64::MAX],
            &[
                NanosDuration(1),
                NanosDuration::from_millis(130),
                NanosDuration::from_secs(3),
            ],
            |rate| rate,
        );
        testing::local_limiter(
            || TokenBucket::<u32, _>::with_window(Millis(1_500)),
            Millis(0),
            &[0, 1, 7, 100],
            &[1, 5, 100],
            &[Millis(1), Millis(130), Millis(3_000)],
            |rate| (rate * 3).div_ceil(2),
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum Step {
        SetLimit(u64),
        Acquire(u64),
        Wait(u64),
    }

    fn any_step() -> impl Strategy<Value = Step> {
        prop_oneof![
            1 => prop_oneof![Just(0), 0..20_u64, 0..2_000_u64].prop_map(Step::SetLimit),
            4 => prop_oneof![0..5_u64, 0..2_000_u64].prop_map(Step::Acquire),
            3 => prop_oneof![0..1_000_u64, 0..3_000_000_000_u64].prop_map(Step::Wait),
        ]
    }

    proptest! {
        /// `docs/design/invariants.md`, I5.
        #[test]
        fn never_admits_more_than_a_burst_and_the_rate(
            window in prop_oneof![Just(1_000), 1..5_000_u64],
            steps in prop::collection::vec(any_step(), 1..150),
        ) {
            let mut bucket = Bucket::with_window(NanosDuration::from_millis(window));
            let burst = |rate: u64| (rate * window).div_ceil(1_000);
            let mut admissions = Admissions::new(burst);
            let mut now = Nanos(0);
            for step in steps {
                match step {
                    Step::SetLimit(rate) => {
                        bucket.set_limit(now, Limit::Rate(rate));
                        admissions.set_rate(now, rate);
                    }
                    Step::Acquire(n) => {
                        if bucket.try_acquire(now, n) {
                            admissions.admit(now, n);
                        }
                    }
                    Step::Wait(nanos) => now.0 += nanos,
                }
            }
        }

        /// Over 1000 seconds, when demand never lets the bucket fill up.
        #[test]
        fn nothing_is_lost_in_the_long_term(
            rate in 2..12_u64,
            gaps in prop::collection::vec(1..=1_000_000_u64, 1..50),
        ) {
            let end = Nanos::from_secs(1_000);
            // Less than one token is left after a call, so the bucket does
            // not fill up before the time in which `rate - 1` tokens arrive.
            let longest = 1_000_000_000 * (rate - 1) / rate;
            let mut bucket = bucket(rate);
            let mut now = Nanos(0);
            let mut admitted = 0;
            for gap in gaps.iter().cycle() {
                now = Nanos(now.0 + (longest * gap).div_ceil(1_000_000).max(1_000_000)).min(end);
                admitted += drain(&mut bucket, now);
                if now == end {
                    break;
                }
            }
            prop_assert_eq!(admitted, rate * 1_000);
        }

        /// The same for a caller that waits as `next_available` says, which
        /// also covers a rate of one per second.
        #[test]
        fn a_caller_that_waits_gets_the_whole_rate(rate in 1..2_000_u64) {
            let mut bucket = bucket(rate);
            let mut now = Nanos(0);
            for _ in 0..rate * 3 {
                now = bucket.next_available(now, 1).unwrap();
                prop_assert!(bucket.try_acquire(now, 1));
            }
            prop_assert_eq!(now, Nanos::from_secs(3));
        }

        #[test]
        fn next_available_is_the_earliest_time(
            rate in 1..=u64::MAX, n: u64, taken: u64, now in 0..1_u64 << 40,
        ) {
            let mut bucket = bucket(rate);
            bucket.try_acquire(Nanos(now), taken);
            match bucket.next_available(Nanos(now), n) {
                None => prop_assert!(n > rate),
                Some(at) => {
                    if at > Nanos(now) {
                        prop_assert!(!bucket.clone().try_acquire(Nanos(at.0 - 1), n));
                    }
                    prop_assert!(bucket.try_acquire(at, n));
                }
            }
        }
    }
}
