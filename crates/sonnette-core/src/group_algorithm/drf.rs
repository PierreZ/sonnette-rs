//! Dominant Resource Fairness.

use super::wide::Wide;
use super::{GroupAlgorithm, GroupClaim};
use crate::Quantity;
use core::cmp::Ordering;
use std::collections::VecDeque;

/// Max-min fairness over the **dominant shares**: the largest share that a
/// claim has of any resource of the group.
///
/// All claims rise together, each with its wants in the same proportion on
/// every resource, until a resource that it wants is full or it has all it
/// wants. What it does not use goes to those that still rise. A claim that
/// wants some of a resource without capacity gets nothing.
///
/// With one resource, the shares are those of [`FairShare`](crate::FairShare).
///
/// Shares are whole units, rounded down. Pick a unit so small that the wants
/// are thousands of units: one unit of a scarce resource can stand for many
/// units of another. One call costs a sort of the claims.
///
/// Source: UCB/EECS-2011-18, §6.1 (progressive filling) and §4.3 (weights);
/// `docs/design/dimensions.md`, "Which algorithm" and "In integers";
/// `docs/design/deviations.md`, D5 and D19;
/// `docs/design/open-questions.md`, OQ-S29 and OQ-S30.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drf;

impl<Q: Quantity> GroupAlgorithm<Q> for Drf {
    fn shares(&self, capacities: &[Q], claims: &[GroupClaim<Q>], requester: usize) -> Vec<Q> {
        let capacities: Vec<u64> = capacities.iter().map(|c| c.to_units()).collect();
        // Those that are not running get nothing: they want nothing, or some
        // of a resource without capacity.
        let mut running: Vec<Runner> = claims
            .iter()
            .enumerate()
            .filter_map(|(position, claim)| Runner::new(position, claim, &capacities))
            .collect();
        running.sort_unstable_by(Runner::cmp_satisfied);
        fill(capacities, running.into(), requester)
            .into_iter()
            .map(Q::from_units)
            .collect()
    }
}

/// A claim whose shares still rise.
struct Runner {
    position: usize,
    wants: Vec<u64>,
    /// The resource of which it wants the largest part.
    dominant: usize,
    /// How fast it fills each resource: its weight times what it would use
    /// with the whole of its dominant resource, in 2^-32 of a unit. At most
    /// the weight times the capacity.
    rates: Vec<Wide>,
}

impl Runner {
    fn new<Q: Quantity>(
        position: usize,
        claim: &GroupClaim<Q>,
        capacities: &[u64],
    ) -> Option<Self> {
        let wants: Vec<u64> = claim.wants.iter().map(|w| w.to_units()).collect();
        assert_eq!(wants.len(), capacities.len(), "one `wants` per capacity");
        let blocked = |j: usize| wants[j] > 0 && capacities[j] == 0;
        if (0..wants.len()).any(blocked) {
            return None;
        }
        // A resource that it does not want may have no capacity, so it takes
        // no part in the comparison.
        let dominant = (0..wants.len())
            .filter(|&j| wants[j] > 0)
            .max_by(|&a, &b| wants[a].cmp_ratio(capacities[a], wants[b], capacities[b]))?;
        let rates = wants
            .iter()
            .map(|&wants_here| {
                let use_of_all =
                    fraction_rounded_up(capacities[dominant], wants_here, wants[dominant]);
                Wide::product(use_of_all, claim.weight.get())
            })
            .collect();
        Some(Self {
            position,
            wants,
            dominant,
            rates,
        })
    }

    /// Orders by the level at which each has all it wants.
    fn cmp_satisfied(&self, other: &Self) -> Ordering {
        let (wants, rate) = (self.wants[self.dominant], self.rates[self.dominant]);
        let (other_wants, other_rate) = (other.wants[other.dominant], other.rates[other.dominant]);
        other_rate
            .times(wants)
            .cmp(&rate.times(other_wants))
            .then(self.position.cmp(&other.position))
    }

    fn is_satisfied_at(&self, level: Level) -> bool {
        let wants = self.wants[self.dominant];
        level.rate.times(wants) <= self.rates[self.dominant].times(level.left)
    }
}

/// `capacity × wants / dominant_wants`, in 2^-32 of a unit, rounded up.
///
/// The first quotient is at most the capacity of the resource of `wants`, so
/// the result has at most 96 bits.
fn fraction_rounded_up(capacity: u64, wants: u64, dominant_wants: u64) -> u128 {
    const FRACTION: u32 = 32;
    let product = u128::from(capacity) * u128::from(wants);
    let dominant_wants = u128::from(dominant_wants);
    let rest = (product % dominant_wants) << FRACTION;
    ((product / dominant_wants) << FRACTION) + rest.div_ceil(dominant_wants)
}

/// How far a resource lets those who use it rise: `left / rate`.
#[derive(Clone, Copy)]
struct Level {
    left: u64,
    rate: Wide,
}

impl Level {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .rate
            .times(self.left)
            .cmp(&self.rate.times(other.left))
    }
}

/// One resource, while it fills.
struct Filling {
    /// The capacity that is not given yet.
    left: u64,
    /// The sum of the rates of those who run.
    rate: Wide,
    /// The sum of the wants of those who run.
    wants: u128,
}

impl Filling {
    /// Whether those who run want more than what is left.
    fn is_tight(&self) -> bool {
        u128::from(self.left) < self.wants
    }

    fn level(&self) -> Level {
        Level {
            left: self.left,
            rate: self.rate,
        }
    }
}

/// The shares of `requester`, by progressive filling. `running` is sorted by
/// [`Runner::cmp_satisfied`].
fn fill(capacities: Vec<u64>, mut running: VecDeque<Runner>, requester: usize) -> Vec<u64> {
    let nothing = vec![0; capacities.len()];
    let mut resources: Vec<Filling> = capacities
        .into_iter()
        .enumerate()
        .map(|(j, left)| Filling {
            left,
            rate: running
                .iter()
                .fold(Wide::ZERO, |sum, runner| sum.plus(runner.rates[j])),
            wants: running.iter().map(|r| u128::from(r.wants[j])).sum(),
        })
        .collect();

    // Each turn stops the first claim, or all those who use one resource.
    while !running.is_empty() {
        let tight: Vec<usize> = (0..resources.len())
            .filter(|&j| resources[j].is_tight())
            .collect();
        let Some(&full) = tight
            .iter()
            .min_by(|&&a, &&b| resources[a].level().cmp(&resources[b].level()))
        else {
            // Nothing is tight: they all get what they want.
            return running
                .into_iter()
                .find(|runner| runner.position == requester)
                .map_or(nothing, |runner| runner.wants);
        };
        let level = resources[full].level();
        if let Some(first) = running.pop_front_if(|first| first.is_satisfied_at(level)) {
            if first.position == requester {
                return first.wants;
            }
            stop(&mut resources, &first, &first.wants);
            continue;
        }
        let (stopped, others) = running
            .into_iter()
            .partition::<VecDeque<_>, _>(|runner| runner.wants[full] > 0);
        running = others;
        for runner in stopped {
            // The level again: rounding down left a bit for this one.
            let level = tight
                .iter()
                .filter(|&&j| runner.wants[j] > 0)
                .map(|&j| resources[j].level())
                .min_by(Level::cmp)
                .expect("it wants some of the full resource");
            let shares = shares_at(&resources, &runner, level);
            if runner.position == requester {
                return shares;
            }
            stop(&mut resources, &runner, &shares);
        }
    }
    nothing
}

/// What `runner` gets when it stops at `level`.
fn shares_at(resources: &[Filling], runner: &Runner, level: Level) -> Vec<u64> {
    resources
        .iter()
        .zip(&runner.wants)
        .zip(&runner.rates)
        .map(|((resource, &wants), rate)| {
            let most = wants.min(resource.left);
            rate.times(level.left).divided_by(level.rate, most)
        })
        .collect()
}

/// Takes `runner`, which got `shares`, out of the sums.
fn stop(resources: &mut [Filling], runner: &Runner, shares: &[u64]) {
    for (j, resource) in resources.iter_mut().enumerate() {
        resource.left -= shares[j];
        resource.rate = resource.rate.minus(runner.rates[j]);
        resource.wants -= u128::from(runner.wants[j]);
    }
}

#[cfg(test)]
mod tests;
