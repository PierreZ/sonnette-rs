//! How the budget of a machine is split between its tenants.

use crate::{Id, Quantity, Weights};
use std::collections::BTreeMap;

/// The caps of all tenants under one budget.
///
/// The cap of a tenant is what [`FairShare`](crate::FairShare) gives it when
/// it wants everything and the others want what they asked for. Calling
/// `FairShare` would sort the claims once for each tenant. Here they are
/// sorted once, and a cap is then a binary search. It is also exact, so a
/// lower budget never gives a higher cap; `FairShare` moves a share by the
/// rounding of the claims before it.
///
/// Source: Doorman algorithm.go:86-206; `docs/design/algorithms.md`, "How
/// sonnette computes it"; `docs/design/machine-limit.md`, "What the machine
/// admits".
#[derive(Clone, Debug)]
pub(super) struct Split<T> {
    /// In units per second, as everything that is asked for.
    budget: u64,
    /// The smallest demand for its weight first.
    claims: Vec<Asked>,
    /// The sums over all claims.
    total: Before,
    positions: BTreeMap<T, usize>,
}

#[derive(Clone, Copy, Debug)]
struct Asked {
    rate: u64,
    weight: u64,
    before: Before,
}

/// The sums over the claims before one.
#[derive(Clone, Copy, Debug, Default)]
struct Before {
    rate: u128,
    weight: u128,
}

impl<T: Id> Split<T> {
    /// `asked` is in key order, each tenant once.
    pub(super) fn new(
        budget: u64,
        asked: impl IntoIterator<Item = (T, u64)>,
        weights: &impl Weights<T>,
    ) -> Self {
        let mut asked: Vec<(T, u64, u64)> = asked
            .into_iter()
            .map(|(tenant, rate)| {
                let weight = weights.weight(&tenant).get();
                (tenant, rate, weight)
            })
            .collect();
        // Stable, so ties stay in key order.
        asked.sort_by(|(_, a, a_weight), (_, b, b_weight)| a.cmp_ratio(*a_weight, *b, *b_weight));

        let mut total = Before::default();
        let mut claims = Vec::with_capacity(asked.len());
        let mut positions = BTreeMap::new();
        for (position, (tenant, rate, weight)) in asked.into_iter().enumerate() {
            claims.push(Asked {
                rate,
                weight,
                before: total,
            });
            total.rate += u128::from(rate);
            total.weight += u128::from(weight);
            positions.insert(tenant, position);
        }
        Self {
            budget,
            claims,
            total,
            positions,
        }
    }

    pub(super) fn budget(&self) -> u64 {
        self.budget
    }

    /// The most that `tenant` gets, in units per second. It may be one that
    /// asked for nothing.
    pub(super) fn cap(&self, tenant: &T, weights: &impl Weights<T>) -> u64 {
        let own = self.positions.get(tenant).copied();
        let (own_rate, weight) = match own {
            Some(position) => (self.claims[position].rate, self.claims[position].weight),
            None => (0, weights.weight(tenant).get()),
        };

        // The tenant wants everything, so it comes after all the others. What
        // is left for the claims from `position` on, and their weight, the
        // tenant included, if all those before got what they asked for.
        let left_at = |position: usize| {
            let before = self
                .claims
                .get(position)
                .map_or(self.total, |claim| claim.before);
            let own_is_before = own.is_some_and(|own| own < position);
            let taken = before.rate - if own_is_before { own_rate.into() } else { 0 };
            let mut rest = self.total.weight - before.weight;
            if own.is_none() || own_is_before {
                rest += u128::from(weight);
            }
            (u128::from(self.budget).saturating_sub(taken), rest)
        };
        let gets_all = |position: usize| {
            let claim = &self.claims[position];
            let (left, rest) = left_at(position);
            left * u128::from(claim.weight) / rest >= u128::from(claim.rate)
        };

        // After the first claim that does not get all it asked for, none does.
        let position_of = |other: usize| other + usize::from(own.is_some_and(|own| own <= other));
        let (mut low, mut high) = (0, self.claims.len() - usize::from(own.is_some()));
        while low < high {
            let middle = low + (high - low) / 2;
            if gets_all(position_of(middle)) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let (left, rest) = left_at(position_of(low));
        // At most the budget, because `rest` includes the tenant's weight.
        u64::try_from(left * u128::from(weight) / rest).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Algorithm, Claim, EqualWeights, FairShare};
    use core::num::NonZeroU64;
    use proptest::prelude::*;

    /// The weights by tenant. The last one is for any other tenant.
    struct Listed(Vec<NonZeroU64>);

    impl Weights<usize> for Listed {
        fn weight(&self, tenant: &usize) -> NonZeroU64 {
            self.0[(*tenant).min(self.0.len() - 1)]
        }
    }

    fn caps(budget: u64, asked: &[u64]) -> Vec<u64> {
        let split = Split::new(budget, asked.iter().copied().enumerate(), &EqualWeights);
        (0..=asked.len())
            .map(|tenant| split.cap(&tenant, &EqualWeights))
            .collect()
    }

    /// `docs/design/machine-limit.md`, "Worked examples". The last cap is that
    /// of a tenant that was not seen.
    #[test]
    fn gives_the_documented_caps() {
        assert_eq!(caps(750, &[1400, 100]), [650, 375, 325]);
        assert_eq!(caps(375, &[1400, 100]), [275, 187, 137]);
        assert_eq!(caps(600, &[300; 4]), [150, 150, 150, 150, 120]);
    }

    #[test]
    fn extreme_cases() {
        assert_eq!(caps(100, &[]), [100]);
        assert_eq!(caps(0, &[5, 0]), [0, 0, 0]);
        let third = u64::MAX / 3;
        assert_eq!(
            caps(u64::MAX, &[u64::MAX; 2]),
            [u64::MAX / 2, u64::MAX / 2, third]
        );
    }

    fn any_rate() -> impl Strategy<Value = u64> {
        prop_oneof![0..10_u64, 0..1_000_u64, 0..1_u64 << 40, any::<u64>()]
    }

    fn any_weight() -> impl Strategy<Value = NonZeroU64> {
        prop_oneof![Just(1), 1..5_u64, 1..=u64::MAX]
            .prop_map(|weight| NonZeroU64::new(weight).expect("not zero"))
    }

    proptest! {
        /// Below by the rounding only, for tenants that asked and for one that
        /// did not.
        #[test]
        fn agrees_with_fair_share(
            budget in any_rate(),
            asked in prop::collection::vec((any_rate(), any_weight()), 0..30),
            weight in any_weight(),
        ) {
            let (rates, mut weights): (Vec<_>, Vec<_>) = asked.into_iter().unzip();
            weights.push(weight);
            let split = Split::new(budget, rates.iter().copied().enumerate(), &Listed(weights.clone()));
            for tenant in 0..=rates.len() {
                let mut claims: Vec<Claim<u64>> = rates
                    .iter()
                    .chain([&0])
                    .zip(&weights)
                    .map(|(&wants, &weight)| Claim { wants, weight })
                    .collect();
                if tenant < rates.len() {
                    claims.pop();
                }
                claims[tenant].wants = u64::MAX;
                let expected = FairShare.share(budget, &claims, tenant);
                let cap = split.cap(&tenant, &Listed(weights.clone()));
                prop_assert!(cap <= expected, "{cap} is above {expected}");
                prop_assert!(cap.saturating_add(claims.len() as u64) >= expected);
            }
        }
    }
}
