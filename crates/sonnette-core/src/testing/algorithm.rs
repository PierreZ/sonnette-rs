use crate::{Algorithm, Claim, Quantity};

/// The contract of [`Algorithm`], for `claims` under each of `capacities`.
///
/// Give it capacities below and above the total of the wants, and claims with
/// several levels of wants and of weights; two equal claims show how ties are
/// rounded. A property test can call it with random arguments.
///
/// Reordering may move a share by as many units as there are claims.
///
/// Source: `docs/design/api.md`, "Conformance suites";
/// `docs/design/algorithms.md`, "The contract" and "Rounding".
///
/// # Panics
///
/// When the implementation breaks the contract.
pub fn algorithm<Q: Quantity>(algorithm: &dyn Algorithm<Q>, capacities: &[Q], claims: &[Claim<Q>]) {
    for &capacity in capacities {
        let shares = checked_shares(algorithm, capacity, claims);

        // Each order of the claims comes with the same order of the shares.
        let mut order: Vec<usize> = (0..claims.len()).rev().collect();
        check_order(algorithm, capacity, claims, &shares, &order);
        order.reverse();
        order.rotate_left(claims.len() / 2);
        check_order(algorithm, capacity, claims, &shares, &order);
    }
}

/// The share of every claim, after the checks that need one order only.
fn checked_shares<Q: Quantity>(
    algorithm: &dyn Algorithm<Q>,
    capacity: Q,
    claims: &[Claim<Q>],
) -> Vec<Q> {
    let mut shares = Vec::with_capacity(claims.len());
    for (requester, claim) in claims.iter().enumerate() {
        let share = algorithm.share(capacity, claims, requester);
        assert!(
            share <= claim.wants,
            "{algorithm:?}: a share of {share:?} exceeds the wants of {claim:?}"
        );
        shares.push(share);
    }
    // After all the others, so that a state that changes shows.
    for (requester, &share) in shares.iter().enumerate() {
        assert_eq!(
            algorithm.share(capacity, claims, requester),
            share,
            "{algorithm:?}: the same arguments must give the same share"
        );
    }
    if algorithm.respects_capacity() {
        let total: u128 = shares
            .iter()
            .map(|share| u128::from(share.to_units()))
            .sum();
        assert!(
            total <= u128::from(capacity.to_units()),
            "{algorithm:?}: the shares {shares:?} exceed the capacity {capacity:?}"
        );
    }
    shares
}

/// Checks that `claims` taken in `order` get about the same `shares`.
fn check_order<Q: Quantity>(
    algorithm: &dyn Algorithm<Q>,
    capacity: Q,
    claims: &[Claim<Q>],
    shares: &[Q],
    order: &[usize],
) {
    let reordered: Vec<Claim<Q>> = order.iter().map(|&i| claims[i]).collect();
    let rounding = claims.len() as u128;
    for (&i, share) in order
        .iter()
        .zip(checked_shares(algorithm, capacity, &reordered))
    {
        let moved = share.to_units().abs_diff(shares[i].to_units());
        assert!(
            u128::from(moved) <= rounding,
            "{algorithm:?}: reordering moved the share of {:?} from {:?} to {share:?}",
            claims[i],
            shares[i]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::algorithm;
    use crate::{Algorithm, Claim};
    use core::num::NonZeroU64;
    use core::sync::atomic::{AtomicU64, Ordering};

    fn check(broken: &dyn Algorithm<u64>) {
        let claims = [100, 50, 10, 100].map(|wants| Claim {
            wants,
            weight: NonZeroU64::MIN,
        });
        algorithm(broken, &[0, 120, 1000], &claims);
    }

    /// An equal part for each: it wastes capacity, but keeps the contract.
    #[derive(Debug)]
    struct EqualParts;

    impl Algorithm<u64> for EqualParts {
        fn share(&self, capacity: u64, claims: &[Claim<u64>], requester: usize) -> u64 {
            claims[requester].wants.min(capacity / claims.len() as u64)
        }
    }

    #[test]
    fn an_algorithm_that_respects_the_capacity_conforms() {
        check(&EqualParts);
    }

    #[derive(Debug)]
    struct Everything;

    impl Algorithm<u64> for Everything {
        fn share(&self, capacity: u64, _: &[Claim<u64>], _: usize) -> u64 {
            capacity
        }
        fn respects_capacity(&self) -> bool {
            false
        }
    }

    #[test]
    #[should_panic(expected = "exceeds the wants")]
    fn more_than_the_wants_is_refused() {
        check(&Everything);
    }

    /// `Static`, which wrongly declares that it respects the capacity.
    #[derive(Debug)]
    struct Overcommitted;

    impl Algorithm<u64> for Overcommitted {
        fn share(&self, capacity: u64, claims: &[Claim<u64>], requester: usize) -> u64 {
            claims[requester].wants.min(capacity)
        }
    }

    #[test]
    #[should_panic(expected = "exceed the capacity")]
    fn more_than_the_capacity_is_refused() {
        check(&Overcommitted);
    }

    #[derive(Debug)]
    struct FirstComeFirstServed;

    impl Algorithm<u64> for FirstComeFirstServed {
        fn share(&self, capacity: u64, claims: &[Claim<u64>], requester: usize) -> u64 {
            let before: u64 = claims[..requester].iter().map(|claim| claim.wants).sum();
            claims[requester].wants.min(capacity.saturating_sub(before))
        }
    }

    #[test]
    #[should_panic(expected = "reordering moved the share")]
    fn a_share_that_depends_on_the_position_is_refused() {
        check(&FirstComeFirstServed);
    }

    #[derive(Debug, Default)]
    struct Counting(AtomicU64);

    impl Algorithm<u64> for Counting {
        fn share(&self, _: u64, claims: &[Claim<u64>], requester: usize) -> u64 {
            let calls = self.0.fetch_add(1, Ordering::Relaxed);
            claims[requester].wants.min(calls)
        }
        fn respects_capacity(&self) -> bool {
            false
        }
    }

    #[test]
    #[should_panic(expected = "must give the same share")]
    fn a_state_that_changes_is_refused() {
        check(&Counting::default());
    }
}
