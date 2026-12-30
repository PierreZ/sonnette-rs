//! An equal share, and a top-up in proportion to the need.

use super::{Algorithm, Claim};
use crate::Quantity;

/// Everybody is sure of an equal share, and what is left by those who want
/// less goes to the others in proportion to how much more each one wants.
///
/// When the capacity is enough for all the wants, everybody gets what it
/// wants. "Equal" means in proportion to the weight.
///
/// Compared with max-min fairness, whoever asks for much more gets more. One
/// call is one pass over the claims, without a sort.
///
/// Rounding moves a share by at most one unit per claim, or by less than two
/// units when it moves it down.
///
/// Source: Doorman algorithm.go:208-293 (`ProportionalShare`);
/// algorithms.md:43-55; `docs/design/algorithms.md`, "`ProportionalShare`";
/// `docs/design/deviations.md`, D5, D8, D13 and D14.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProportionalShare;

impl<Q: Quantity> Algorithm<Q> for ProportionalShare {
    fn share(&self, capacity: Q, claims: &[Claim<Q>], requester: usize) -> Q {
        let total_weight: u128 = claims.iter().map(|c| u128::from(c.weight.get())).sum();
        // What a claim is sure of: its equal share, if it wants that much.
        let sure = |claim: &Claim<Q>| {
            let equal = capacity.mul_ratio(claim.weight.get(), total_weight);
            equal.min(claim.wants)
        };

        let mut total_wants: u128 = 0;
        let mut total_sure: u128 = 0;
        for claim in claims {
            total_wants += u128::from(claim.wants.to_units());
            total_sure += u128::from(sure(claim).to_units());
        }

        let wants = claims[requester].wants;
        let sure = sure(&claims[requester]);
        if total_wants <= u128::from(capacity.to_units()) || wants == sure {
            return wants;
        }

        // The wants exceed the capacity, so the need exceeds the extra
        // capacity: it is not zero, and the top-up stays below the wants.
        let extra_capacity = capacity.saturating_sub(Q::from_units_saturating(total_sure));
        let extra_need = total_wants - total_sure;
        let top_up = wants
            .saturating_sub(sure)
            .mul_ratio(extra_capacity.to_units(), extra_need);
        sure.saturating_add(top_up)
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
            .map(|requester| ProportionalShare.share(capacity, claims, requester))
            .collect()
    }

    fn shares(capacity: u64, list: &[(u64, u64)]) -> Vec<u64> {
        all_shares(capacity, &claims(list))
    }

    /// What each claim is granted when they arrive one after the other at an
    /// empty allocator: the share among those known so far, bounded by what
    /// is available (`docs/design/algorithms.md`, "The contract").
    fn grants_on_arrival(capacity: u64, list: &[(u64, u64)]) -> Vec<u64> {
        let claims = claims(list);
        let mut held = 0;
        (0..claims.len())
            .map(|i| {
                let share = ProportionalShare.share(capacity, &claims[..=i], i);
                let grant = share.min(capacity - held);
                held += grant;
                grant
            })
            .collect()
    }

    /// Doorman algorithms.md:47-53, in hundredths: 69.69, 40.31 and 10.
    #[test]
    fn gives_the_documented_example() {
        assert_eq!(
            shares(12_000, &[(100_000, 1), (5_000, 1), (1_000, 1)]),
            [6_969, 4_030, 1_000]
        );
    }

    /// Doorman `algorithm_test.go:199-240`, `TestProportionalShare`. The
    /// second half starts from an empty store.
    #[test]
    fn passes_the_test_of_doorman() {
        assert_eq!(shares(120, &[(60, 1), (60, 1), (10, 1)]), [55, 55, 10]);
        assert_eq!(
            grants_on_arrival(120, &[(60, 1), (75, 1), (10, 1)]),
            [60, 60, 0]
        );
    }

    /// Doorman `algorithm_test.go:242-283`,
    /// `TestProportionalShareWithMultipleSubclients`.
    #[test]
    fn passes_the_subclients_test_of_doorman() {
        let list = [(65, 3), (45, 2), (20, 1)];
        assert_eq!(shares(120, &list), [60, 40, 20]);
        assert_eq!(grants_on_arrival(120, &list), [65, 45, 10]);
    }

    /// `docs/design/deviations.md`, D14: the second claim passes the capacity
    /// with its new wants, so it gets its share and not all that is free.
    #[test]
    fn the_new_wants_count_in_the_overload_test() {
        assert_eq!(shares(100, &[(20, 1), (90, 1)]), [20, 80]);
        assert_eq!(shares(100, &[(50, 1), (90, 1)]), [50, 50]);
    }

    /// The equal shares are 3.33: the unit that rounding drops is extra
    /// capacity.
    #[test]
    fn the_units_dropped_by_the_equal_shares_are_handed_out() {
        assert_eq!(shares(10, &[(3, 1), (3, 1), (9, 1)]), [3, 3, 4]);
    }

    #[test]
    fn a_lone_claim_gets_what_it_wants_up_to_the_capacity() {
        assert_eq!(shares(100, &[(80, 7)]), [80]);
        assert_eq!(shares(100, &[(120, 7)]), [100]);
        assert_eq!(shares(0, &[(120, 7)]), [0]);
    }

    /// The reference counts in this fraction of a unit.
    const SCALE: u128 = 1 << 16;

    /// The algorithm as Doorman's documentation describes it
    /// (algorithms.md:43-55): give each the minimum of its wants and its
    /// equal share, then split what is left on the table in proportion to the
    /// surplus needs. In units of `1 / SCALE`.
    fn reference(capacity: u64, claims: &[Claim<u64>]) -> Vec<u128> {
        let weights: u128 = claims.iter().map(|c| u128::from(c.weight.get())).sum();
        let mut left_on_the_table = 0;
        let mut surplus_need = 0;
        let mut first = Vec::new();
        for claim in claims {
            let wants = u128::from(claim.wants) * SCALE;
            let equal = u128::from(capacity) * SCALE * u128::from(claim.weight.get()) / weights;
            left_on_the_table += equal.saturating_sub(wants);
            surplus_need += wants.saturating_sub(equal);
            first.push((wants.min(equal), wants.saturating_sub(equal)));
        }
        // Nobody gets a top-up above its need.
        let top_ups = left_on_the_table.min(surplus_need);
        first
            .into_iter()
            .map(|(held, need)| held + (need * top_ups).checked_div(surplus_need).unwrap_or(0))
            .collect()
    }

    #[test]
    fn the_reference_gives_the_documented_example() {
        let claims = claims(&[(1000, 1), (50, 1), (10, 1)]);
        let hundredths: Vec<u128> = reference(120, &claims)
            .into_iter()
            .map(|share| (share * 100 + SCALE / 2) / SCALE)
            .collect();
        assert_eq!(hundredths, [6_969, 4_031, 1_000]);
    }

    /// Small numbers, where rounding matters, and large ones. They stay below
    /// 2^40 and the weights below 2^20, so that the reference does not
    /// overflow.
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
            let shares = all_shares(capacity, &claims);
            for (&share, reference) in shares.iter().zip(reference(capacity, &claims)) {
                let share = u128::from(share) * SCALE;
                prop_assert!(share <= reference + claims.len() as u128 * SCALE);
                prop_assert!(share + 2 * SCALE >= reference);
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
        fn enough_capacity_gives_everybody_its_wants(
            (_, claims) in any_case(),
            more in 0..1000_u64,
        ) {
            let wants: Vec<u64> = claims.iter().map(|claim| claim.wants).collect();
            let capacity = wants.iter().sum::<u64>() + more;
            prop_assert_eq!(all_shares(capacity, &claims), wants);
        }

        #[test]
        fn everybody_is_sure_of_its_equal_share((capacity, claims) in any_case()) {
            let weights: u128 = claims.iter().map(|c| u128::from(c.weight.get())).sum();
            for (share, claim) in all_shares(capacity, &claims).into_iter().zip(&claims) {
                let equal = u128::from(capacity) * u128::from(claim.weight.get()) / weights;
                prop_assert!(u128::from(share) >= equal.min(u128::from(claim.wants)));
            }
        }

        #[test]
        fn wanting_more_never_gives_less(
            (capacity, mut claims) in any_case(),
            requester: prop::sample::Index,
            more in any_wants(),
        ) {
            let requester = requester.index(claims.len());
            let before = ProportionalShare.share(capacity, &claims, requester);
            claims[requester].wants += more;
            prop_assert!(ProportionalShare.share(capacity, &claims, requester) >= before);
        }

        #[test]
        fn conforms(
            (capacity, claims) in any_case(),
            extreme in prop::collection::vec((any::<u64>(), 1..=u64::MAX), 0..20),
        ) {
            testing::algorithm(&ProportionalShare, &[0, capacity, u64::MAX], &claims);
            let extreme = self::claims(&extreme);
            testing::algorithm(&ProportionalShare, &[0, capacity, u64::MAX], &extreme);
        }
    }
}
