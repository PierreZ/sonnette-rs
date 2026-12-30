//! How the capacity of one resource is split.

mod fair_share;
mod proportional_share;

pub use fair_share::FairShare;
pub use proportional_share::ProportionalShare;

use crate::Quantity;
use core::fmt::Debug;
use core::num::NonZeroU64;

/// What one participant asks for, and how much it counts.
///
/// Source: Doorman algorithm.go:27-40 (`Request`). The weight stands for
/// `Subclients` (`docs/design/deviations.md`, D13). There is no `Has`: the
/// allocator looks at it, not the algorithm (D1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Claim<Q> {
    /// The capacity that the participant desires.
    pub wants: Q,
    /// Its weight: twice the weight is a right to twice the capacity.
    pub weight: NonZeroU64,
}

/// How the capacity of a resource is split between those who claim it.
///
/// An implementation is a pure function: it has no state that changes and no
/// time, and the same arguments give the same share. It does not see what
/// anybody holds; the allocator bounds the share by what is available.
///
/// The configuration of a resource picks an algorithm at run time, so the
/// trait is object-safe, and an allocator that holds one can move between
/// threads.
///
/// `testing::algorithm` (feature `testing`) checks the contract.
///
/// Source: Doorman algorithm.go:42-44 (`Algorithm`);
/// `docs/design/algorithms.md`, "The contract"; `docs/design/deviations.md`,
/// D1.
pub trait Algorithm<Q: Quantity>: Debug + Send + Sync {
    /// The share of `claims[requester]` when `capacity` is split between all
    /// `claims`: what it should hold once everybody has refreshed. Never more
    /// than it wants.
    ///
    /// The claims are in key order. The position breaks ties, so that
    /// rounding never hands out the same unit twice.
    ///
    /// Source: `docs/design/algorithms.md`, "The contract" and "Rounding";
    /// `docs/design/deviations.md`, D5 and D8.
    ///
    /// # Panics
    ///
    /// May panic when `requester` is not an index of `claims`.
    fn share(&self, capacity: Q, claims: &[Claim<Q>], requester: usize) -> Q;

    /// Whether the shares of all claims add up to at most the capacity.
    ///
    /// When false, the allocator grants the share as it is, to each client
    /// alone: it neither bounds it by what is available nor shares between
    /// tenants first.
    ///
    /// Source: `docs/design/algorithms.md`, "The contract" and "Two levels".
    fn respects_capacity(&self) -> bool {
        true
    }
}

/// Everybody gets what it wants. The capacity means nothing.
///
/// Source: Doorman algorithm.go:64-72 (`NoAlgorithm`); algorithms.md:17-27.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoAlgorithm;

impl<Q: Quantity> Algorithm<Q> for NoAlgorithm {
    fn share(&self, _capacity: Q, claims: &[Claim<Q>], requester: usize) -> Q {
        claims[requester].wants
    }

    fn respects_capacity(&self) -> bool {
        false
    }
}

/// Each client gets what it wants, up to the capacity.
///
/// The capacity is the most that **one client** can get, not the total. The
/// weights mean nothing.
///
/// Source: Doorman algorithm.go:74-84 (`Static`); algorithms.md:29-41.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Static;

impl<Q: Quantity> Algorithm<Q> for Static {
    fn share(&self, capacity: Q, claims: &[Claim<Q>], requester: usize) -> Q {
        capacity.min(claims[requester].wants)
    }

    fn respects_capacity(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use proptest::prelude::*;

    fn claims(wants: &[u64]) -> Vec<Claim<u64>> {
        let weight = NonZeroU64::MIN;
        wants.iter().map(|&wants| Claim { wants, weight }).collect()
    }

    fn shares(algorithm: &dyn Algorithm<u64>, capacity: u64, wants: &[u64]) -> Vec<u64> {
        let claims = claims(wants);
        (0..claims.len())
            .map(|requester| algorithm.share(capacity, &claims, requester))
            .collect()
    }

    /// Doorman algorithms.md:23-27.
    #[test]
    fn none_gives_the_documented_example() {
        let wants = [100, 10, 1000];
        assert_eq!(shares(&NoAlgorithm, 120, &wants), wants);
    }

    /// Doorman `algorithm_test.go:64-84`, `TestNoAlgorithm`.
    #[test]
    fn none_passes_the_test_of_doorman() {
        assert_eq!(shares(&NoAlgorithm, 0, &[10, 100]), [10, 100]);
    }

    /// Doorman algorithms.md:37-41.
    #[test]
    fn static_gives_the_documented_example() {
        assert_eq!(shares(&Static, 120, &[50, 200, 300]), [50, 120, 120]);
    }

    /// Doorman `algorithm_test.go:86-107`, `TestStatic`.
    #[test]
    fn static_passes_the_test_of_doorman() {
        assert_eq!(shares(&Static, 100, &[100, 10, 120]), [100, 10, 100]);
    }

    #[test]
    fn a_resource_can_pick_its_algorithm_at_run_time() {
        let algorithms: Vec<Box<dyn Algorithm<u64>>> =
            vec![Box::new(NoAlgorithm), Box::new(Static)];
        let shares: Vec<_> = algorithms
            .iter()
            .map(|algorithm| algorithm.share(100, &claims(&[120]), 0))
            .collect();
        assert_eq!(shares, [120, 100]);
        assert!(algorithms.iter().all(|a| !a.respects_capacity()));
    }

    fn any_claim() -> impl Strategy<Value = Claim<u64>> {
        (any::<u64>(), any::<NonZeroU64>()).prop_map(|(wants, weight)| Claim { wants, weight })
    }

    proptest! {
        #[test]
        fn none_and_static_conform(
            capacity: u64,
            claims in prop::collection::vec(any_claim(), 0..20),
        ) {
            let capacities = [0, capacity, u64::MAX];
            testing::algorithm(&NoAlgorithm, &capacities, &claims);
            testing::algorithm(&Static, &capacities, &claims);
        }
    }
}
