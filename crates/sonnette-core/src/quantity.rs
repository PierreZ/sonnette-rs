//! What a capacity is measured in.

use core::cmp::Ordering;
use core::fmt::Debug;

/// An amount of capacity: requests, bytes, tokens, or a fixed-point value.
///
/// A quantity is a count of its smallest unit, up to `u64::MAX` units. The
/// two required conversions carry all the arithmetic, so a fixed-point type
/// only has to say what its smallest unit is. Divisions round down, so shares
/// never add up to more than what was split.
///
/// For a rate the period is one second: a capacity of 100 is 100 units per
/// second.
///
/// Source: Doorman design.md:116 (the unit is the caller's);
/// `docs/design/deviations.md`, D5 (no floating point).
pub trait Quantity: Copy + Ord + Debug {
    /// Nothing.
    const ZERO: Self;

    /// The number of smallest units. Keeps the order of the values.
    ///
    /// Source: `docs/design/deviations.md`, D5.
    fn to_units(self) -> u64;

    /// The largest value that is at most `units` smallest units.
    ///
    /// Source: `docs/design/deviations.md`, D5 (rounded down).
    fn from_units(units: u64) -> Self;

    /// As [`from_units`](Self::from_units), from a wider count. Saturates.
    ///
    /// Source: `docs/design/deviations.md`, D5.
    #[must_use]
    fn from_units_saturating(units: u128) -> Self {
        Self::from_units(u64::try_from(units).unwrap_or(u64::MAX))
    }

    /// `self + other`, or the largest value.
    ///
    /// Source: `docs/design/deviations.md`, D5.
    #[must_use]
    fn saturating_add(self, other: Self) -> Self {
        Self::from_units(self.to_units().saturating_add(other.to_units()))
    }

    /// `self − other`, or zero.
    ///
    /// Source: `docs/design/deviations.md`, D5 and D8 (never negative).
    #[must_use]
    fn saturating_sub(self, other: Self) -> Self {
        Self::from_units(self.to_units().saturating_sub(other.to_units()))
    }

    /// `self × num / den`, rounded down. Saturates; `den` must not be zero.
    ///
    /// Source: `docs/design/algorithms.md`, "Rounding"; `docs/design/deviations.md`, D5.
    #[must_use]
    fn mul_ratio(self, num: u64, den: u128) -> Self {
        let product = u128::from(self.to_units()) * u128::from(num);
        Self::from_units_saturating(product / den)
    }

    /// Compares `self / den` with `other / other_den`, exactly.
    ///
    /// The algorithms sort by `wants / weight` with it.
    ///
    /// Source: `docs/design/algorithms.md`, "How sonnette computes it".
    #[must_use]
    fn cmp_ratio(self, den: u64, other: Self, other_den: u64) -> Ordering {
        let left = u128::from(self.to_units()) * u128::from(other_den);
        let right = u128::from(other.to_units()) * u128::from(den);
        left.cmp(&right)
    }
}

impl Quantity for u64 {
    const ZERO: Self = 0;

    fn to_units(self) -> u64 {
        self
    }

    fn from_units(units: u64) -> Self {
        units
    }
}

impl Quantity for u32 {
    const ZERO: Self = 0;

    fn to_units(self) -> u64 {
        u64::from(self)
    }

    fn from_units(units: u64) -> Self {
        Self::try_from(units).unwrap_or(Self::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn mul_ratio_on_hand_picked_values() {
        assert_eq!(10_u64.mul_ratio(1, 3), 3);
        assert_eq!(10_u64.mul_ratio(2, 3), 6);
        assert_eq!(0_u64.mul_ratio(7, 3), 0);
        assert_eq!(u64::MAX.mul_ratio(u64::MAX, u128::from(u64::MAX)), u64::MAX);
        assert_eq!(u64::MAX.mul_ratio(1, 2), u64::MAX / 2);
    }

    #[test]
    fn arithmetic_saturates() {
        assert_eq!(u64::MAX.mul_ratio(2, 1), u64::MAX);
        assert_eq!(Quantity::saturating_add(u64::MAX, 1), u64::MAX);
        assert_eq!(Quantity::saturating_sub(1_u64, 2), 0);
        assert_eq!(u32::from_units(u64::MAX), u32::MAX);
        assert_eq!(u32::MAX.mul_ratio(2, 1), u32::MAX);
    }

    proptest! {
        #[test]
        fn mul_ratio_is_the_floor(x: u64, num: u64, den in 1..=u64::MAX) {
            let product = u128::from(x) * u128::from(num);
            let den = u128::from(den);
            let floor = product / den;
            let got = u128::from(x.mul_ratio(num, den));
            prop_assert_eq!(got, floor.min(u128::from(u64::MAX)));
            prop_assert!(got * den <= product);
        }

        #[test]
        fn a_ratio_of_one_changes_nothing(x: u64, d in 1..=u64::MAX) {
            prop_assert_eq!(x.mul_ratio(d, u128::from(d)), x);
        }

        #[test]
        fn cmp_ratio_agrees_with_cross_multiplication(
            a: u64, b in 1..=u64::MAX, c: u64, d in 1..=u64::MAX,
        ) {
            let exact = (u128::from(a) * u128::from(d)).cmp(&(u128::from(c) * u128::from(b)));
            prop_assert_eq!(a.cmp_ratio(b, c, d), exact);
        }
    }
}
