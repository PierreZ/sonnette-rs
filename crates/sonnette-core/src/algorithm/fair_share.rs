//! Max-min fairness.

use super::{Algorithm, Claim};
use crate::Quantity;

/// Everybody is sure of an equal share, and what is left by those who want
/// less goes to the others in equal parts, until nothing is left.
///
/// This is max-min fairness: nobody can get more without taking from somebody
/// who has less or the same. "Equal" means in proportion to the weight.
///
/// Doorman's code stops after two rounds of sharing what is left, and its last
/// round can give more than a client wants. This one goes on to the end, as
/// Doorman's documentation describes it.
///
/// Rounding moves a share by less than one unit per claim, and one call costs
/// a sort of the claims.
///
/// Source: Doorman algorithm.go:86-206 (`FairShare`); algorithms.md:57-69;
/// `docs/design/algorithms.md`, "How sonnette computes it";
/// `docs/design/deviations.md`, D6, D8 and D13.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FairShare;

impl<Q: Quantity> Algorithm<Q> for FairShare {
    fn share(&self, capacity: Q, claims: &[Claim<Q>], requester: usize) -> Q {
        // The smallest wants for its weight first: what such a claim leaves is
        // then shared by all the claims after it.
        let mut order: Vec<usize> = (0..claims.len()).collect();
        order.sort_unstable_by(|&a, &b| {
            let (left, right) = (&claims[a], &claims[b]);
            left.wants
                .cmp_ratio(left.weight.get(), right.wants, right.weight.get())
                .then(a.cmp(&b))
        });

        let take = |remaining: Q, remaining_weight: u128, claim: &Claim<Q>| {
            let equal = remaining.mul_ratio(claim.weight.get(), remaining_weight);
            equal.min(claim.wants)
        };

        let mut remaining = capacity;
        let mut remaining_weight: u128 = claims.iter().map(|c| u128::from(c.weight.get())).sum();
        for claim in order
            .into_iter()
            .take_while(|&i| i != requester)
            .map(|i| &claims[i])
        {
            remaining = remaining.saturating_sub(take(remaining, remaining_weight, claim));
            remaining_weight -= u128::from(claim.weight.get());
        }
        take(remaining, remaining_weight, &claims[requester])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use core::num::NonZeroU64;
    use proptest::prelude::*;

    /// Claims from (wants, weight).
    fn claims(claims: &[(u64, u64)]) -> Vec<Claim<u64>> {
        claims
            .iter()
            .map(|&(wants, weight)| Claim {
                wants,
                weight: NonZeroU64::new(weight).expect("a weight is not zero"),
            })
            .collect()
    }

    fn all_shares(capacity: u64, claims: &[Claim<u64>]) -> Vec<u64> {
        (0..claims.len())
            .map(|requester| FairShare.share(capacity, claims, requester))
            .collect()
    }

    fn shares(capacity: u64, list: &[(u64, u64)]) -> Vec<u64> {
        all_shares(capacity, &claims(list))
    }

    /// Doorman `algorithm_test.go:109-130`, `TestFairShare`.
    #[test]
    fn passes_the_test_of_doorman() {
        assert_eq!(shares(120, &[(1000, 1), (60, 1), (10, 1)]), [55, 55, 10]);
    }

    /// Doorman `algorithm_test.go:132-153`, `TestFairShareLowerExtra`.
    #[test]
    fn passes_the_lower_extra_test_of_doorman() {
        assert_eq!(shares(120, &[(1000, 1), (50, 1), (10, 1)]), [60, 50, 10]);
    }

    /// Doorman `algorithm_test.go:156-197`,
    /// `TestFairShareWithMultipleSubclients`.
    #[test]
    fn passes_the_subclients_test_of_doorman() {
        assert_eq!(shares(120, &[(1000, 6), (500, 4), (200, 2)]), [60, 40, 20]);
        assert_eq!(
            shares(1000, &[(2000, 10), (500, 10), (700, 30)]),
            [200, 200, 600]
        );
    }

    /// `docs/design/algorithms.md`, "Where Doorman's code is not max-min", in
    /// tenths. Doorman's code gives 263.3 to the last three.
    #[test]
    fn goes_on_after_two_rounds() {
        let wants = [(0, 1), (210, 1), (262, 1), (1000, 1), (1000, 1)];
        assert_eq!(shares(1000, &wants), [0, 210, 262, 264, 264]);
    }

    /// `docs/design/algorithms.md`, "Examples".
    #[test]
    fn a_weight_is_a_right_to_more() {
        assert_eq!(shares(100, &[(80, 3), (80, 1)]), [75, 25]);
    }

    #[test]
    fn a_tie_is_broken_by_the_position() {
        assert_eq!(shares(11, &[(9, 1), (9, 1), (9, 1)]), [3, 4, 4]);
    }

    #[test]
    fn a_lone_claim_gets_what_it_wants_up_to_the_capacity() {
        assert_eq!(shares(100, &[(80, 7)]), [80]);
        assert_eq!(shares(100, &[(120, 7)]), [100]);
        assert_eq!(shares(0, &[(120, 7)]), [0]);
    }

    /// The reference counts in this fraction of a unit.
    const SCALE: u128 = 1 << 32;

    /// Max-min fairness as Doorman describes it (algorithm.go:86-94): give
    /// everybody who is not satisfied an equal part of what is left, until
    /// nothing changes. In units of `1 / SCALE`.
    fn reference(capacity: u64, claims: &[Claim<u64>]) -> Vec<u128> {
        let wants = |i: usize| u128::from(claims[i].wants) * SCALE;
        let weight = |i: usize| u128::from(claims[i].weight.get());
        let mut left = u128::from(capacity) * SCALE;
        let mut held = vec![0; claims.len()];
        loop {
            let hungry: Vec<usize> = (0..claims.len()).filter(|&i| held[i] < wants(i)).collect();
            let hungry_weight: u128 = hungry.iter().map(|&i| weight(i)).sum();
            let mut given = 0;
            for i in hungry {
                let part = (left * weight(i) / hungry_weight).min(wants(i) - held[i]);
                held[i] += part;
                given += part;
            }
            if given == 0 {
                return held;
            }
            left -= given;
        }
    }

    #[test]
    fn the_reference_gives_the_documented_example() {
        let claims = claims(&[(0, 1), (210, 1), (262, 1), (1000, 1), (1000, 1)]);
        let expected = [0, 210, 262, 264, 264].map(|units| units * SCALE);
        for (got, expected) in reference(1000, &claims).into_iter().zip(expected) {
            assert!(got.abs_diff(expected) < 10, "{got} is not {expected}");
        }
    }

    /// Small numbers, where rounding and ties matter, and large ones. They
    /// stay below 2^40 and the weights below 2^20, so that the reference does
    /// not overflow.
    fn any_wants() -> impl Strategy<Value = u64> {
        prop_oneof![0..10_u64, 0..1000_u64, 0..1_u64 << 40]
    }

    fn any_weight() -> impl Strategy<Value = u64> {
        prop_oneof![Just(1), 1..5_u64, 1..1_u64 << 20]
    }

    /// 1 to 50 claims, with a capacity from nothing to a bit more than all
    /// the wants.
    fn any_case() -> impl Strategy<Value = (u64, Vec<Claim<u64>>)> {
        prop::collection::vec((any_wants(), any_weight()), 1..=50).prop_flat_map(|list| {
            let total: u64 = list.iter().map(|&(wants, _)| wants).sum();
            (0..=total + total / 4 + 1, Just(claims(&list)))
        })
    }

    proptest! {
        #[test]
        fn agrees_with_the_reference((capacity, claims) in any_case()) {
            let rounding = claims.len() as u128 * SCALE;
            let shares = all_shares(capacity, &claims);
            for (&share, reference) in shares.iter().zip(reference(capacity, &claims)) {
                let share = u128::from(share) * SCALE;
                prop_assert!(share.abs_diff(reference) <= rounding);
            }
        }

        #[test]
        fn hands_out_the_capacity_and_no_more((capacity, claims) in any_case()) {
            let shares = all_shares(capacity, &claims);
            for (share, claim) in shares.iter().zip(&claims) {
                prop_assert!(*share <= claim.wants);
            }
            let total: u64 = shares.iter().sum();
            let wants: u64 = claims.iter().map(|claim| claim.wants).sum();
            prop_assert!(total <= capacity);
            prop_assert!(total + claims.len() as u64 >= capacity.min(wants));
        }

        #[test]
        fn nobody_has_more_than_an_unsatisfied_equal((capacity, claims) in any_case()) {
            let shares = all_shares(capacity, &claims);
            let rounding = claims.len() as u64;
            for (poor, claim) in shares.iter().zip(&claims) {
                if *poor == claim.wants {
                    continue;
                }
                for (rich, other) in shares.iter().zip(&claims) {
                    if other.weight == claim.weight {
                        prop_assert!(*rich <= poor + rounding);
                    }
                }
            }
        }

        #[test]
        fn wanting_more_never_gives_less(
            (capacity, mut claims) in any_case(),
            requester: prop::sample::Index,
            more in any_wants(),
        ) {
            let requester = requester.index(claims.len());
            let before = FairShare.share(capacity, &claims, requester);
            claims[requester].wants += more;
            prop_assert!(FairShare.share(capacity, &claims, requester) >= before);
        }

        #[test]
        fn conforms(
            (capacity, claims) in any_case(),
            extreme in prop::collection::vec((any::<u64>(), 1..=u64::MAX), 0..20),
        ) {
            testing::algorithm(&FairShare, &[0, capacity, u64::MAX], &claims);
            let extreme = self::claims(&extreme);
            testing::algorithm(&FairShare, &[0, capacity, u64::MAX], &extreme);
        }
    }
}
