//! The limit of one machine, under the quotas of its tenants.

mod config;
mod split;

pub use config::{MachineConfig, MachineConfigError, Percent};

use crate::{Duration, EqualWeights, Id, Limit, LocalLimiter, Quantity, Timestamp};
use crate::{TokenBucket, Weights};
use split::Split;
use std::cmp::Reverse;
use std::collections::BTreeMap;

const NANOS_PER_SEC: u128 = 1_000_000_000;

/// Refuses work when the machine that does it is full, whatever the quotas
/// say, and tells when some of the work should move.
///
/// The program measures how busy the machine is and gives the percentage to
/// [`set_usage`](Self::set_usage), at regular intervals. Below the limit of
/// the [`MachineConfig`], the machine admits everything. At the limit, it
/// admits half of what it did, and half again at each report that is still at
/// the limit. That budget is split between the tenants with max-min fairness,
/// so a quiet tenant is not refused because of a noisy one. It measures
/// nothing and moves nothing.
///
/// The usage must stay high while work waits: a machine whose queue does not
/// show looks free while it is still behind.
///
/// When a `now` is earlier than one seen before, the latest one counts
/// (`docs/design/open-questions.md`, OQ-S12); a method that takes `&self` does
/// not record its `now`.
///
/// The type parameters are the identifiers of tenants (`T`), the quantity
/// that measures the cost of work (`Q`), the time (`I`) and the weights of the
/// tenants (`W`).
///
/// Source: `DynamoDB` ATC'22 §4.1.1 (a bucket for the node under those of the
/// partitions) and §4.3 (the signal and the report); Dynamo SOSP'07 §6.5 (a
/// limit that follows a measure); `docs/design/machine-limit.md`;
/// `docs/design/deviations.md`, D25.
#[derive(Clone, Debug)]
pub struct Machine<T, Q, I: Timestamp, W = EqualWeights> {
    config: MachineConfig,
    weights: W,
    /// The latest time seen.
    last: I,
    /// The time of the last report that counted, or of the creation.
    period_start: I,
    /// What was asked for since then.
    counts: BTreeMap<T, Count>,
    usage: Option<Percent>,
    /// The last complete period.
    period: Option<Period<T, I::Duration>>,
    rebalance: bool,
    limitation: Option<Limitation<T, Q, I>>,
}

/// In units of cost.
#[derive(Clone, Copy, Debug, Default)]
struct Count {
    admitted: u128,
    refused: u128,
}

impl Count {
    fn asked(self) -> u128 {
        self.admitted.saturating_add(self.refused)
    }
}

#[derive(Clone, Debug)]
struct Period<T, D> {
    length: D,
    counts: BTreeMap<T, Count>,
}

/// What is in force while the machine limits.
#[derive(Clone, Debug)]
struct Limitation<T, Q, I> {
    since: I,
    split: Split<T>,
    /// For the tenants that asked for work since the limitation started.
    buckets: BTreeMap<T, TokenBucket<Q, I>>,
}

impl<T: Id, Q: Quantity, I: Timestamp> Limitation<T, Q, I> {
    fn cap(&self, tenant: &T, weights: &impl Weights<T>) -> Limit<Q> {
        Limit::Rate(Q::from_units(self.split.cap(tenant, weights)))
    }

    /// The bucket of a tenant that has none yet, as if it had been there,
    /// unused, since the limitation started.
    fn unused_bucket(&self, tenant: &T, weights: &impl Weights<T>) -> TokenBucket<Q, I> {
        let mut bucket = TokenBucket::default();
        bucket.set_limit(self.since, self.cap(tenant, weights));
        bucket
    }
}

/// What a [`Machine`] says about itself, for a program that talks to a
/// balancer.
///
/// Source: `DynamoDB` ATC'22 §4.3 (the candidates that a node reports);
/// `docs/design/machine-limit.md`, "The report".
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MachineReport<T, D> {
    /// The last usage and its age. `None` before the first one.
    pub usage: Option<(Percent, D)>,
    /// The machine limits what it admits now.
    pub limiting: bool,
    /// The same as [`Machine::should_rebalance`].
    pub rebalance: bool,
    /// The length of the last complete period, between two usages. `None`
    /// before the first one.
    pub period: Option<D>,
    /// What each tenant asked for in that period. The one that asked for the
    /// most is first, and ties are in key order.
    pub tenants: Vec<TenantLoad<T>>,
}

/// What a tenant asked of a [`Machine`] in one period, in smallest units of
/// cost.
///
/// Work that the quota of the tenant refused never reaches the machine and is
/// not here.
///
/// Source: `DynamoDB` ATC'22 §4.3; `docs/design/machine-limit.md`, "The
/// report".
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantLoad<T> {
    /// Who asked.
    pub tenant: T,
    /// What the machine admitted.
    pub admitted: u128,
    /// What the machine refused.
    pub refused: u128,
}

impl<T, Q, I, W> Machine<T, Q, I, W>
where
    T: Id,
    Q: Quantity,
    I: Timestamp,
    W: Weights<T>,
{
    /// A machine that admits everything until its usage says otherwise. The
    /// first period starts at `now`.
    ///
    /// Source: `docs/design/machine-limit.md`, "The model" and "Old and
    /// missing reports"; `docs/design/open-questions.md`, OQ-S43.
    #[must_use]
    pub fn new(now: I, config: MachineConfig, weights: W) -> Self {
        Self {
            config,
            weights,
            last: now,
            period_start: now,
            counts: BTreeMap::new(),
            usage: None,
            period: None,
            rebalance: false,
            limitation: None,
        }
    }

    /// Tells how busy the machine is, and ends the period that started at the
    /// last call. What the machine admits from now on follows from the usage
    /// and from what was asked for in that period.
    ///
    /// Call it at regular intervals that are longer than the measure takes to
    /// react: a machine that is told twice of the same peak halves twice. With
    /// several usages, such as CPU and disk, give the highest. A call whose
    /// time is not after that of the last one, or of [`new`](Self::new),
    /// changes nothing.
    ///
    /// When the calls stop, the machine keeps its state. The age in the
    /// [`report`](Self::report) shows it.
    ///
    /// Source: Dynamo SOSP'07 §6.5; `docs/design/machine-limit.md`, "Usage"
    /// and "What the machine admits"; `docs/design/deviations.md`, D25;
    /// `docs/design/open-questions.md`, OQ-S41 to OQ-S43.
    pub fn set_usage(&mut self, now: I, usage: Percent) {
        // Zero also when `now` is earlier.
        if now.saturating_duration_since(self.period_start) == I::Duration::ZERO {
            return;
        }
        let now = self.advance(now);
        let length = now.saturating_duration_since(self.period_start);
        let counts = core::mem::take(&mut self.counts);

        // Limiting lowers the usage, which must not take the signal back.
        let limited = self.limitation.is_some();
        if usage >= self.config.signal() {
            self.rebalance = true;
        } else if !limited && self.config.is_under(usage, self.config.signal()) {
            self.rebalance = false;
        }

        let admitted = counts.values().map(|count| count.admitted);
        let admitted = per_second(admitted.fold(0, u128::saturating_add), length);
        self.limitation = self.next_budget(usage, admitted).map(|budget| {
            let asked = counts
                .iter()
                .map(|(tenant, count)| (tenant.clone(), per_second(count.asked(), length)));
            let split = Split::new(budget, asked, &self.weights);
            let mut limitation = match self.limitation.take() {
                Some(limitation) => Limitation {
                    split,
                    ..limitation
                },
                None => Limitation {
                    since: now,
                    split,
                    buckets: BTreeMap::new(),
                },
            };
            let mut buckets = core::mem::take(&mut limitation.buckets);
            for (tenant, bucket) in &mut buckets {
                bucket.set_limit(now, limitation.cap(tenant, &self.weights));
            }
            limitation.buckets = buckets;
            limitation
        });

        self.usage = Some(usage);
        self.period_start = now;
        self.period = Some(Period { length, counts });
    }

    /// The rule from a usage to a budget for all tenants, in units per second.
    /// `None` admits everything. `admitted` is the rate of the period that
    /// ends.
    ///
    /// This is the only place that knows the rule.
    ///
    /// Source: `docs/design/machine-limit.md`, "What the machine admits";
    /// `docs/design/deviations.md`, D25.
    fn next_budget(&self, usage: Percent, admitted: u64) -> Option<u64> {
        let limit = self.config.limit();
        let budget = self.limitation.as_ref().map(|it| it.split.budget());
        if usage >= limit {
            Some(budget.unwrap_or(admitted) / 2)
        } else if self.config.is_under(usage, limit) {
            None
        } else {
            budget
        }
    }

    /// Admits work of a tenant that costs `cost` and returns true, or admits
    /// none of it and returns false.
    ///
    /// Only the machine is asked here, not the quota of the tenant. The unit
    /// of the cost is the program's, the same for all work on this machine: 1
    /// for each request, or its bytes. Rates of cost are counted in whole
    /// units per second, so take a unit that is small beside what a tenant
    /// does in a second.
    ///
    /// Source: `DynamoDB` ATC'22 §4.1.1; `docs/design/machine-limit.md`, "What
    /// the machine admits" and "The cost of a piece of work";
    /// `docs/design/invariants.md`, I10 and I11.
    pub fn try_acquire(&mut self, now: I, tenant: &T, cost: Q) -> bool {
        let now = self.advance(now);
        let admitted = self.limitation.as_mut().is_none_or(|limitation| {
            if let Some(bucket) = limitation.buckets.get_mut(tenant) {
                return bucket.try_acquire(now, cost);
            }
            let mut bucket = limitation.unused_bucket(tenant, &self.weights);
            let admitted = bucket.try_acquire(now, cost);
            limitation.buckets.insert(tenant.clone(), bucket);
            admitted
        });

        if !self.counts.contains_key(tenant) {
            self.counts.insert(tenant.clone(), Count::default());
        }
        if let Some(count) = self.counts.get_mut(tenant) {
            let sum = if admitted {
                &mut count.admitted
            } else {
                &mut count.refused
            };
            *sum = sum.saturating_add(cost.to_units().into());
        }
        admitted
    }

    /// The earliest time at which [`try_acquire`](Self::try_acquire) admits
    /// this work: `now` exactly when it would admit it now, and `None` when
    /// the limitation in force never does. It takes and counts nothing.
    ///
    /// It is not a reservation, and the next [`set_usage`](Self::set_usage)
    /// can change the answer, as a response does for
    /// [`Client::next_available`](crate::Client::next_available).
    ///
    /// Source: Doorman ratelimiter.go:214-228 (`Wait`);
    /// `docs/design/machine-limit.md`, "The answer to an acquire";
    /// `docs/design/open-questions.md`, OQ-S28.
    #[must_use]
    pub fn next_available(&self, now: I, tenant: &T, cost: Q) -> Option<I> {
        let Some(limitation) = &self.limitation else {
            return Some(now);
        };
        let latest = self.last.max(now);
        let at = match limitation.buckets.get(tenant) {
            Some(bucket) => bucket.next_available(latest, cost),
            None => limitation
                .unused_bucket(tenant, &self.weights)
                .next_available(latest, cost),
        }?;
        Some(if at == latest { now } else { at })
    }

    /// Whether some of the work should move to another machine.
    ///
    /// It starts when the usage reaches the signal threshold. It ends when the
    /// usage is below that less the margin, after a period in which the
    /// machine did not limit. [`report`](Self::report) says which tenants are
    /// the heaviest.
    ///
    /// Source: `DynamoDB` ATC'22 §4.3; `docs/design/machine-limit.md`, "The
    /// thresholds".
    #[must_use]
    pub fn should_rebalance(&self) -> bool {
        self.rebalance
    }

    /// The state of the machine, and what its tenants asked for in the last
    /// complete period.
    ///
    /// Source: `DynamoDB` ATC'22 §4.3; `docs/design/machine-limit.md`, "The
    /// report".
    #[must_use]
    pub fn report(&self, now: I) -> MachineReport<T, I::Duration> {
        let age = self
            .last
            .max(now)
            .saturating_duration_since(self.period_start);
        let counts = self.period.iter().flat_map(|period| &period.counts);
        let mut counts: Vec<(&T, Count)> = counts.map(|(tenant, count)| (tenant, *count)).collect();
        // Stable, so ties stay in key order.
        counts.sort_by_key(|(_, count)| Reverse(count.asked()));
        MachineReport {
            usage: self.usage.map(|usage| (usage, age)),
            limiting: self.limitation.is_some(),
            rebalance: self.rebalance,
            period: self.period.as_ref().map(|period| period.length),
            tenants: counts
                .into_iter()
                .map(|(tenant, count)| TenantLoad {
                    tenant: tenant.clone(),
                    admitted: count.admitted,
                    refused: count.refused,
                })
                .collect(),
        }
    }

    /// Records `now`, and returns the latest time seen.
    fn advance(&mut self, now: I) -> I {
        self.last = self.last.max(now);
        self.last
    }
}

/// `units` over `length`, which is not zero, in units per second.
fn per_second(units: u128, length: impl Duration) -> u64 {
    let rate = units.saturating_mul(NANOS_PER_SEC) / length.as_nanos().max(1);
    u64::try_from(rate).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests;
