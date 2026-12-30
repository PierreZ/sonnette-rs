//! Integers of 256 bits, with the few operations that DRF needs.

/// An unsigned integer of 256 bits.
///
/// DRF compares and divides products of a capacity, a weight and a use in
/// fractions of a unit, which do not fit in 128 bits
/// (`docs/design/dimensions.md`, "In integers"). The largest is a sum of
/// products of 160 bits, times 64 bits, so nothing overflows here for less
/// than 2^32 claims.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Wide {
    // The order of the fields is the order of the values.
    high: u128,
    low: u128,
}

impl Wide {
    pub(super) const ZERO: Self = Self { high: 0, low: 0 };

    /// `a × b`.
    pub(super) fn product(a: u128, b: u64) -> Self {
        Self { high: 0, low: a }.times(b)
    }

    /// `self × factor`.
    pub(super) fn times(self, factor: u64) -> Self {
        const HALF: u32 = 64;
        let factor = u128::from(factor);
        let bottom = (self.low & u128::from(u64::MAX)) * factor;
        let middle = (self.low >> HALF) * factor + (bottom >> HALF);
        Self {
            high: self.high * factor + (middle >> HALF),
            low: (middle << HALF) | (bottom & u128::from(u64::MAX)),
        }
    }

    pub(super) fn plus(self, other: Self) -> Self {
        let (low, carry) = self.low.overflowing_add(other.low);
        Self {
            high: self.high + other.high + u128::from(carry),
            low,
        }
    }

    /// `self − other`, which must not be negative.
    pub(super) fn minus(self, other: Self) -> Self {
        let (low, borrow) = self.low.overflowing_sub(other.low);
        Self {
            high: self.high - other.high - u128::from(borrow),
            low,
        }
    }

    /// `self / divisor` rounded down, or `most` if that is less. The divisor
    /// must not be zero.
    pub(super) fn divided_by(self, divisor: Self, most: u64) -> u64 {
        if self.high == 0 && divisor.high == 0 {
            let quotient = self.low / divisor.low;
            return u64::try_from(quotient).map_or(most, |quotient| quotient.min(most));
        }
        // One bit of the quotient at a time, from the highest one.
        (0..u64::BITS).rev().fold(0, |quotient, bit| {
            let next = quotient | (1 << bit);
            if next <= most && divisor.times(next) <= self {
                next
            } else {
                quotient
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use num_bigint::BigUint;
    use proptest::prelude::*;

    fn big(value: Wide) -> BigUint {
        (BigUint::from(value.high) << 128_u32) + value.low
    }

    /// Values of every length up to 192 bits, so that a product by 64 bits
    /// fits.
    fn any_wide() -> impl Strategy<Value = Wide> {
        (any::<u64>(), any::<u128>(), 0..128_u32).prop_map(|(high, low, shift)| Wide {
            high: u128::from(high) >> shift,
            low: low >> shift.saturating_sub(64),
        })
    }

    #[test]
    fn carries_between_the_halves() {
        let low = Wide::product(u128::MAX, 1);
        let one = Wide::product(1, 1);
        assert_eq!(low.plus(one), Wide { high: 1, low: 0 });
        assert_eq!(low.plus(one).minus(one), low);
        assert_eq!(low.times(2).high, 1);
    }

    #[test]
    fn a_quotient_stops_at_the_most() {
        let large = Wide::product(u128::MAX, u64::MAX);
        let one = Wide::product(1, 1);
        assert_eq!(large.divided_by(one, 7), 7);
        assert_eq!(large.divided_by(one, u64::MAX), u64::MAX);
        assert_eq!(one.divided_by(large, 7), 0);
        assert_eq!(large.divided_by(large, 7), 1);
    }

    proptest! {
        #[test]
        fn agrees_with_big_integers(
            a in any_wide(), b in any_wide(), long: u128, factor: u64, most: u64,
        ) {
            prop_assert_eq!(big(Wide::product(long, factor)), BigUint::from(long) * factor);
            prop_assert_eq!(big(a.times(factor)), big(a) * factor);
            prop_assert_eq!(big(a.plus(b)), big(a) + big(b));
            prop_assert_eq!(a.cmp(&b), big(a).cmp(&big(b)));
            prop_assert_eq!(a.plus(b).minus(b), a);
            if b != Wide::ZERO {
                let quotient = (big(a) / big(b)).min(most.into());
                prop_assert_eq!(BigUint::from(a.divided_by(b, most)), quotient);
            }
        }
    }
}
