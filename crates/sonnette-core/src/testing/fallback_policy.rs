use crate::{Expired, FallbackPolicy, Limit, Quantity};
use core::fmt::Debug;

/// The contract of [`FallbackPolicy`], for every combination of `amounts` as
/// the wants, the last capacity and the safe capacity, the last two also
/// absent.
///
/// `bounded` declares that the policy never admits more than the client
/// wants. It is true for [`Pessimistic`](crate::Pessimistic) and
/// [`Optimistic`](crate::Optimistic), and false for
/// [`SafeCapacity`](crate::SafeCapacity) and for a policy that returns
/// [`Limit::Unlimited`].
///
/// Give it zero and a few other amounts.
///
/// Source: `docs/design/api.md`, "Conformance suites"; Doorman
/// design.md:283-291.
///
/// # Panics
///
/// When the implementation breaks the contract, or when `amounts` is empty.
pub fn fallback_policy<Q: Quantity>(
    policy: &(impl FallbackPolicy<Q> + ?Sized),
    bounded: bool,
    amounts: &[Q],
) {
    assert!(!amounts.is_empty(), "the suite needs amounts");
    let states = states(amounts);
    let limits: Vec<Limit<Q>> = states.iter().map(|state| policy.limit(state)).collect();
    for (expired, &limit) in states.iter().zip(&limits) {
        if bounded {
            check_bound(expired, &limit);
        }
        // After all the others, so that a state that changes shows.
        assert_eq!(
            policy.limit(expired),
            limit,
            "the same arguments must give the same limit: {expired:?}"
        );
    }
}

fn states<Q: Copy>(amounts: &[Q]) -> Vec<Expired<Q>> {
    let optional = || core::iter::once(None).chain(amounts.iter().copied().map(Some));
    let mut states = Vec::new();
    for &wants in amounts {
        for last_capacity in optional() {
            for safe_capacity in optional() {
                states.push(Expired {
                    wants,
                    last_capacity,
                    safe_capacity,
                });
            }
        }
    }
    states
}

fn check_bound<Q: Ord + Debug>(expired: &Expired<Q>, limit: &Limit<Q>) {
    let within = match limit {
        Limit::Rate(rate) => *rate <= expired.wants,
        Limit::Unlimited => false,
    };
    assert!(
        within,
        "a bounded policy must not exceed the wants: {limit:?} for {expired:?}"
    );
}

#[cfg(test)]
mod tests {
    use super::fallback_policy;
    use crate::{Expired, FallbackPolicy, Limit, SafeCapacity};
    use core::cell::Cell;

    const AMOUNTS: [u64; 3] = [0, 10, 100];

    /// The value −1 of Doorman's configuration.md (OQ-S18).
    struct Off;

    impl FallbackPolicy<u64> for Off {
        fn limit(&self, _: &Expired<u64>) -> Limit<u64> {
            Limit::Unlimited
        }
    }

    #[test]
    fn a_policy_without_limit_conforms_as_a_trait_object() {
        let policy: &dyn FallbackPolicy<u64> = &Off;
        fallback_policy(policy, false, &AMOUNTS);
    }

    #[test]
    #[should_panic(expected = "must not exceed the wants")]
    fn no_limit_is_refused_from_a_bounded_policy() {
        fallback_policy(&Off, true, &AMOUNTS);
    }

    #[test]
    #[should_panic(expected = "must not exceed the wants")]
    fn a_rate_above_the_wants_is_refused_from_a_bounded_policy() {
        fallback_policy(&SafeCapacity, true, &AMOUNTS);
    }

    /// Gives less at each call.
    struct Fading(Cell<u64>);

    impl FallbackPolicy<u64> for Fading {
        fn limit(&self, _: &Expired<u64>) -> Limit<u64> {
            self.0.set(self.0.get() - 1);
            Limit::Rate(self.0.get())
        }
    }

    #[test]
    #[should_panic(expected = "must give the same limit")]
    fn a_state_that_changes_is_refused() {
        fallback_policy(&Fading(Cell::new(1000)), false, &AMOUNTS);
    }
}
