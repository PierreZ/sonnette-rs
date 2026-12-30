use crate::{Duration, Timestamp};

/// The contract of [`Timestamp`] and of its [`Duration`], over every pair of
/// `points` and `lengths`.
///
/// The sums of a point and a length must be representable: saturation is
/// tested by the type itself.
///
/// Source: `docs/design/api.md`, "Conformance suites".
///
/// # Panics
///
/// When the implementation breaks the contract.
pub fn timestamp<I: Timestamp>(points: &[I], lengths: &[I::Duration]) {
    let zero = <I::Duration as Duration>::ZERO;
    assert_eq!(zero.as_nanos(), 0, "ZERO must be zero nanoseconds");
    for &d in lengths {
        assert!(d >= zero, "{d:?} is below ZERO");
        assert_eq!(
            <I::Duration as Duration>::from_nanos(d.as_nanos()),
            d,
            "{d:?} must survive a trip through nanoseconds"
        );
        for &e in lengths {
            assert_eq!(
                d.cmp(&e),
                d.as_nanos().cmp(&e.as_nanos()),
                "nanoseconds must keep the order of {d:?} and {e:?}"
            );
        }
    }
    for &p in points {
        assert_eq!(p.saturating_add(zero), p, "ZERO must be neutral");
        for &d in lengths {
            let later = p.saturating_add(d);
            assert_eq!(
                later.saturating_duration_since(p),
                d,
                "{d:?} added to {p:?} must be measured back"
            );
            assert_eq!(later > p, d > zero, "order must agree with addition");
            assert_eq!(
                p.saturating_duration_since(later),
                zero,
                "a time before {p:?} must give zero"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::timestamp;
    use crate::{Nanos, NanosDuration};
    use core::time::Duration;

    #[test]
    fn the_default_types_conform() {
        timestamp(
            &[Nanos(0), Nanos(1), Nanos::from_secs(1_000_000)],
            &[
                NanosDuration(0),
                NanosDuration(1),
                NanosDuration::from_secs(60),
            ],
        );
        timestamp(
            &[Duration::ZERO, Duration::from_secs(5)],
            &[
                Duration::ZERO,
                Duration::from_nanos(1),
                Duration::from_secs(9),
            ],
        );
    }
}
