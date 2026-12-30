use crate::Quantity;
use core::cmp::Ordering;

/// The contract of [`Quantity`], over every pair of `samples`.
///
/// Give it small, large and extreme values of the type.
///
/// Source: `docs/design/api.md`, "Conformance suites".
///
/// # Panics
///
/// When the implementation breaks the contract.
pub fn quantity<Q: Quantity>(samples: &[Q]) {
    assert_eq!(Q::ZERO.to_units(), 0, "ZERO must be zero units");
    for &a in samples {
        assert!(a >= Q::ZERO, "{a:?} is below ZERO");
        assert_eq!(
            Q::from_units(a.to_units()),
            a,
            "{a:?} must survive a trip through units"
        );
        assert_eq!(a.saturating_add(Q::ZERO), a, "ZERO must be neutral");
        assert_eq!(a.saturating_sub(Q::ZERO), a, "ZERO must be neutral");
        assert_eq!(a.saturating_sub(a), Q::ZERO, "{a:?} − itself");
        assert_eq!(a.mul_ratio(3, 3), a, "a ratio of one must change nothing");
        assert_eq!(a.mul_ratio(0, 3), Q::ZERO, "a ratio of zero");
        for &b in samples {
            assert_eq!(
                a.cmp(&b),
                a.to_units().cmp(&b.to_units()),
                "units must keep the order of {a:?} and {b:?}"
            );
            let sum = a.saturating_add(b);
            assert!(sum >= a && sum >= b, "{a:?} + {b:?} must not wrap");
            if a < b {
                assert_eq!(a.saturating_sub(b), Q::ZERO, "{a:?} − {b:?}");
            } else {
                assert_eq!(
                    a.saturating_sub(b).saturating_add(b),
                    a,
                    "{a:?} − {b:?} + {b:?}"
                );
            }
            assert_eq!(a.cmp_ratio(1, b, 1), a.cmp(&b), "ratios over one");
            if b > Q::ZERO {
                assert_eq!(b.cmp_ratio(2, b, 1), Ordering::Less, "a half of {b:?}");
                let part = a.mul_ratio(b.to_units(), u128::from(b.to_units()) + 1);
                assert!(part <= a, "a part of {a:?} must not exceed it");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::quantity;
    use crate::Quantity;

    #[test]
    fn the_default_types_conform() {
        quantity(&[0_u64, 1, 2, 3, 10, 1_000_003, u64::MAX - 1, u64::MAX]);
        quantity(&[0_u32, 1, 2, 3, 10, u32::MAX - 1, u32::MAX]);
    }

    /// Hundredths, as a project could write them.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct Hundredths(u64);

    impl Quantity for Hundredths {
        const ZERO: Self = Self(0);
        fn to_units(self) -> u64 {
            self.0
        }
        fn from_units(units: u64) -> Self {
            Self(units)
        }
    }

    #[test]
    fn a_fixed_point_type_conforms() {
        quantity(&[Hundredths(0), Hundredths(150), Hundredths(u64::MAX)]);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct Lossy(u64);

    impl Quantity for Lossy {
        const ZERO: Self = Self(0);
        fn to_units(self) -> u64 {
            self.0 / 2
        }
        fn from_units(units: u64) -> Self {
            Self(units)
        }
    }

    #[test]
    #[should_panic(expected = "must survive a trip through units")]
    fn a_broken_type_is_refused() {
        quantity(&[Lossy(3)]);
    }
}
