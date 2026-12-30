use crate::{GroupAlgorithm, GroupClaim, Quantity};

/// The contract of [`GroupAlgorithm`], for `claims` under each of
/// `capacities`, which has the capacities of a whole group in each entry.
///
/// Give it capacities below and above the total of the wants, and claims that
/// want the resources in different proportions, or none of some. A property
/// test can call it with random arguments.
///
/// It does not compare orders of the claims: one unit of a scarce resource can
/// stand for many of another.
///
/// Source: `docs/design/api.md`, "Conformance suites";
/// `docs/design/dimensions.md`, "In integers".
///
/// # Panics
///
/// When the implementation breaks the contract.
pub fn group_algorithm<Q: Quantity>(
    algorithm: &dyn GroupAlgorithm<Q>,
    capacities: &[Vec<Q>],
    claims: &[GroupClaim<Q>],
) {
    for capacities in capacities {
        let all: Vec<Vec<Q>> = (0..claims.len())
            .map(|requester| algorithm.shares(capacities, claims, requester))
            .collect();
        for (requester, (shares, claim)) in all.iter().zip(claims).enumerate() {
            assert_eq!(
                shares.len(),
                capacities.len(),
                "{algorithm:?}: one share per resource"
            );
            assert!(
                shares.iter().zip(&claim.wants).all(|(s, wants)| s <= wants),
                "{algorithm:?}: the shares {shares:?} exceed the wants of {claim:?}"
            );
            // After all the others, so that a state that changes shows.
            assert_eq!(
                &algorithm.shares(capacities, claims, requester),
                shares,
                "{algorithm:?}: the same arguments must give the same shares"
            );
        }
        for (resource, capacity) in capacities.iter().enumerate() {
            let total: u128 = all
                .iter()
                .map(|shares| u128::from(shares[resource].to_units()))
                .sum();
            assert!(
                total <= u128::from(capacity.to_units()),
                "{algorithm:?}: the shares {all:?} exceed the capacity {capacity:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::group_algorithm;
    use crate::{GroupAlgorithm, GroupClaim};
    use core::num::NonZeroU64;
    use core::sync::atomic::{AtomicU64, Ordering};

    fn check(broken: &dyn GroupAlgorithm<u64>) {
        let claims = [[100, 50], [50, 200], [0, 10], [100, 0]].map(|wants| GroupClaim {
            wants: wants.to_vec(),
            weight: NonZeroU64::MIN,
        });
        let capacities = [vec![0, 0], vec![120, 100], vec![1000, 1000]];
        group_algorithm(broken, &capacities, &claims);
    }

    /// An equal part of each resource: not fair, but it keeps the contract.
    #[derive(Debug)]
    struct EqualParts;

    impl GroupAlgorithm<u64> for EqualParts {
        fn shares(&self, capacities: &[u64], claims: &[GroupClaim<u64>], i: usize) -> Vec<u64> {
            let wants = capacities.iter().zip(&claims[i].wants);
            wants
                .map(|(capacity, &wants)| wants.min(capacity / claims.len() as u64))
                .collect()
        }
    }

    #[test]
    fn an_algorithm_that_keeps_the_contract_conforms() {
        check(&EqualParts);
    }

    #[derive(Debug)]
    struct Everything;

    impl GroupAlgorithm<u64> for Everything {
        fn shares(&self, capacities: &[u64], _: &[GroupClaim<u64>], _: usize) -> Vec<u64> {
            capacities.to_vec()
        }
    }

    #[test]
    #[should_panic(expected = "exceed the wants")]
    fn more_than_the_wants_is_refused() {
        check(&Everything);
    }

    /// It looks at the first resource only.
    #[derive(Debug)]
    struct FirstResource;

    impl GroupAlgorithm<u64> for FirstResource {
        fn shares(&self, capacities: &[u64], claims: &[GroupClaim<u64>], i: usize) -> Vec<u64> {
            let mut shares = claims[i].wants.clone();
            shares[0] = shares[0].min(capacities[0] / claims.len() as u64);
            shares
        }
    }

    #[test]
    #[should_panic(expected = "exceed the capacity")]
    fn more_than_the_capacity_of_one_resource_is_refused() {
        check(&FirstResource);
    }

    #[derive(Debug)]
    struct Short;

    impl GroupAlgorithm<u64> for Short {
        fn shares(&self, _: &[u64], _: &[GroupClaim<u64>], _: usize) -> Vec<u64> {
            vec![0]
        }
    }

    #[test]
    #[should_panic(expected = "one share per resource")]
    fn a_missing_share_is_refused() {
        check(&Short);
    }

    #[derive(Debug, Default)]
    struct Counting(AtomicU64);

    impl GroupAlgorithm<u64> for Counting {
        fn shares(&self, _: &[u64], claims: &[GroupClaim<u64>], i: usize) -> Vec<u64> {
            let calls = self.0.fetch_add(1, Ordering::Relaxed);
            claims[i].wants.iter().map(|&w| w.min(calls)).collect()
        }
    }

    #[test]
    #[should_panic(expected = "must give the same shares")]
    fn a_state_that_changes_is_refused() {
        check(&Counting::default());
    }
}
