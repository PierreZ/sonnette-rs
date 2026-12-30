//! Time as the caller sees it.
//!
//! The core never reads a clock: each method that needs the time takes it as
//! an argument (`docs/design/deviations.md`, D1). Two processes may have
//! clocks with different origins, so a [`Timestamp`] never travels in a
//! message; only a [`Duration`] does (D2).

use core::fmt::Debug;

/// A length of time.
///
/// Source: `docs/design/deviations.md`, D15. Doorman counts whole seconds
/// (doorman.proto:18); here the caller picks the type.
pub trait Duration: Copy + Ord + Debug {
    /// No time at all.
    const ZERO: Self;

    /// The length in nanoseconds.
    ///
    /// Source: `docs/design/deviations.md`, D15.
    fn as_nanos(self) -> u128;

    /// The longest representable length that is at most `nanos` nanoseconds.
    ///
    /// Source: `docs/design/deviations.md`, D15.
    fn from_nanos(nanos: u128) -> Self;

    /// `self × num / den`, rounded down. Saturates; `den` must not be zero.
    ///
    /// Source: `docs/design/deviations.md`, D3 (a lease shortened for clock
    /// drift).
    #[must_use]
    fn mul_ratio(self, num: u64, den: u64) -> Self {
        let (num, den) = (u128::from(num), u128::from(den));
        let nanos = self.as_nanos();
        // Split so that the product stays exact for any length below 2^64 × den.
        let whole = (nanos / den).saturating_mul(num);
        let rest = (nanos % den) * num / den;
        Self::from_nanos(whole.saturating_add(rest))
    }
}

/// A point in time on the clock of one process.
///
/// Source: `docs/design/deviations.md`, D1. Doorman calls `time.Now()`
/// (store.go:161); here the caller passes the time in.
pub trait Timestamp: Copy + Ord + Debug {
    /// The distance between two points.
    type Duration: Duration;

    /// The point `duration` later, or the last representable point.
    ///
    /// Source: `docs/design/deviations.md`, D1; Doorman store.go:161 (the expiry of a lease).
    #[must_use]
    fn saturating_add(self, duration: Self::Duration) -> Self;

    /// The time since `earlier`, or zero if `earlier` is later than `self`.
    ///
    /// Source: `docs/design/deviations.md`, D1; `docs/design/open-questions.md`, OQ-S12.
    #[must_use]
    fn saturating_duration_since(self, earlier: Self) -> Self::Duration;
}

/// The default [`Timestamp`]: nanoseconds since an origin that the caller
/// chooses.
///
/// Source: `docs/design/deviations.md`, D15.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Nanos(pub u64);

/// The default [`Duration`]: a number of nanoseconds, up to about 584 years.
///
/// Source: `docs/design/deviations.md`, D15.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NanosDuration(pub u64);

impl Nanos {
    /// The point `secs` seconds after the origin. Saturates.
    ///
    /// Source: `docs/design/deviations.md`, D15.
    #[must_use]
    pub const fn from_secs(secs: u64) -> Self {
        Self(NanosDuration::from_secs(secs).0)
    }

    /// The point `millis` milliseconds after the origin. Saturates.
    ///
    /// Source: `docs/design/deviations.md`, D15.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(NanosDuration::from_millis(millis).0)
    }
}

impl NanosDuration {
    /// A length of `secs` seconds. Saturates.
    ///
    /// Source: `docs/design/deviations.md`, D15.
    #[must_use]
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs.saturating_mul(1_000_000_000))
    }

    /// A length of `millis` milliseconds. Saturates.
    ///
    /// Source: `docs/design/deviations.md`, D15.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis.saturating_mul(1_000_000))
    }
}

/// The point `since_origin` after the origin, for example what
/// `Instant::elapsed` returns. Saturates.
///
/// Source: `docs/design/deviations.md`, D1 and D15.
impl From<core::time::Duration> for Nanos {
    fn from(since_origin: core::time::Duration) -> Self {
        Self(NanosDuration::from(since_origin).0)
    }
}

/// The same length. Saturates.
///
/// Source: `docs/design/deviations.md`, D15.
impl From<core::time::Duration> for NanosDuration {
    fn from(length: core::time::Duration) -> Self {
        Self::from_nanos(length.as_nanos())
    }
}

/// The same length, exactly: for a program that sleeps.
///
/// Source: `docs/design/deviations.md`, D15.
impl From<NanosDuration> for core::time::Duration {
    fn from(length: NanosDuration) -> Self {
        Self::from_nanos(length.0)
    }
}

impl Duration for NanosDuration {
    const ZERO: Self = Self(0);

    fn as_nanos(self) -> u128 {
        u128::from(self.0)
    }

    fn from_nanos(nanos: u128) -> Self {
        Self(u64::try_from(nanos).unwrap_or(u64::MAX))
    }
}

impl Timestamp for Nanos {
    type Duration = NanosDuration;

    fn saturating_add(self, duration: NanosDuration) -> Self {
        Self(self.0.saturating_add(duration.0))
    }

    fn saturating_duration_since(self, earlier: Self) -> NanosDuration {
        NanosDuration(self.0.saturating_sub(earlier.0))
    }
}

impl Duration for core::time::Duration {
    const ZERO: Self = Self::ZERO;

    fn as_nanos(self) -> u128 {
        Self::as_nanos(&self)
    }

    fn from_nanos(nanos: u128) -> Self {
        const NANOS_PER_SEC: u128 = 1_000_000_000;
        match u64::try_from(nanos / NANOS_PER_SEC) {
            // The remainder is below 10^9, so the conversion cannot fail.
            Ok(secs) => Self::new(secs, u32::try_from(nanos % NANOS_PER_SEC).unwrap_or(0)),
            Err(_) => Self::MAX,
        }
    }
}

/// A [`core::time::Duration`] since an origin that the caller chooses.
impl Timestamp for core::time::Duration {
    type Duration = Self;

    fn saturating_add(self, duration: Self) -> Self {
        Self::saturating_add(self, duration)
    }

    fn saturating_duration_since(self, earlier: Self) -> Self {
        self.saturating_sub(earlier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_duration_added_is_measured_back() {
        let start = Nanos::from_millis(7);
        let end = start.saturating_add(NanosDuration::from_secs(3));
        assert_eq!(
            end.saturating_duration_since(start),
            NanosDuration::from_secs(3)
        );
        assert_eq!(start.saturating_duration_since(end), NanosDuration::ZERO);
    }

    #[test]
    fn arithmetic_saturates() {
        let end = Nanos(u64::MAX);
        assert_eq!(end.saturating_add(NanosDuration(1)), end);
        assert_eq!(NanosDuration::from_secs(u64::MAX).0, u64::MAX);
        assert_eq!(NanosDuration::from_nanos(u128::MAX).0, u64::MAX);
        assert_eq!(NanosDuration(u64::MAX).mul_ratio(3, 2).0, u64::MAX);
        assert_eq!(
            <core::time::Duration as Duration>::from_nanos(u128::MAX),
            core::time::Duration::MAX
        );
    }

    #[test]
    fn a_lease_shortened_for_drift_is_rounded_down() {
        let lease = NanosDuration::from_secs(60);
        assert_eq!(lease.mul_ratio(95, 105).0, 54_285_714_285);
    }

    #[test]
    fn the_time_of_the_standard_library_saturates() {
        let last = core::time::Duration::from_nanos(u64::MAX);
        let after = last + core::time::Duration::from_nanos(1);
        for long in [last, after, core::time::Duration::MAX] {
            assert_eq!(Nanos::from(long), Nanos(u64::MAX));
            assert_eq!(NanosDuration::from(long), NanosDuration(u64::MAX));
        }
    }

    proptest! {
        #[test]
        fn the_time_of_the_standard_library_is_exact(nanos: u64) {
            let length = core::time::Duration::from(NanosDuration(nanos));
            prop_assert_eq!(length.as_nanos(), u128::from(nanos));
            prop_assert_eq!(NanosDuration::from(length), NanosDuration(nanos));
            prop_assert_eq!(Nanos::from(length), Nanos(nanos));
        }

        #[test]
        fn mul_ratio_is_the_floor(n: u64, num in 0..=u64::MAX, den in 1..=u64::MAX) {
            let exact = u128::from(n) * u128::from(num) / u128::from(den);
            prop_assert_eq!(
                NanosDuration(n).mul_ratio(num, den),
                NanosDuration::from_nanos(exact)
            );
        }
    }
}
