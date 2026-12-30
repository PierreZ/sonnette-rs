//! A capacity that is itself a lease, from an allocator above.

use crate::{Duration, Quantity, ResourceConfig, Timestamp};
use std::collections::BTreeMap;

/// What the parent granted to this allocator, for one tenant and resource: the
/// capacity that [`Allocator`](crate::Allocator) splits between the clients of
/// this tenant.
///
/// Source: Doorman design.md:512, 530 and resource.go:62-70 (the capacity of a
/// server is the lease that it has from the one above); `docs/design/tree.md`,
/// "The lease of a node"; `docs/design/deviations.md`, D20.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParentLease<Q, I> {
    /// The capacity granted.
    pub capacity: Q,
    /// The last point at which the lease is valid, on the clock of this
    /// allocator. It counts from the moment when the request was made, and is
    /// shortened for clock drift, as that of a client
    /// (`docs/design/deviations.md`, D3).
    pub expiry: I,
    /// The safe capacity of the grant. It is for one machine, so it goes down
    /// the tree as it is.
    pub safe_capacity: Option<Q>,
}

/// The leases from the parent, one per tenant.
#[derive(Debug)]
pub(super) struct ParentLeases<T, Q, I>(BTreeMap<T, ParentLease<Q, I>>);

impl<T: Ord, Q: Quantity, I: Timestamp> ParentLeases<T, Q, I> {
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Takes the new capacity, and the later of the two ends: leases that were
    /// given out may last until the earlier one.
    ///
    /// Source: `docs/design/deviations.md`, D24.
    pub(super) fn renew(&mut self, tenant: T, mut lease: ParentLease<Q, I>) {
        if let Some(old) = self.0.get(&tenant) {
            lease.expiry = lease.expiry.max(old.expiry);
        }
        self.0.insert(tenant, lease);
    }

    pub(super) fn get(&self, now: I, tenant: &T) -> Option<&ParentLease<Q, I>> {
        self.0.get(tenant).filter(|lease| now <= lease.expiry)
    }

    /// Removes the leases that have expired.
    pub(super) fn clean(&mut self, now: I) {
        self.0.retain(|_, lease| now <= lease.expiry);
    }

    /// The sum of the capacities, in units.
    pub(super) fn capacity(&self, now: I) -> u128 {
        let valid = self.0.values().filter(|lease| now <= lease.expiry);
        valid.map(|it| u128::from(it.capacity.to_units())).sum()
    }
}

/// What a grant can be at one moment.
#[derive(Clone, Copy, Debug)]
pub(super) struct Terms<Q, D> {
    /// The capacity to split: of the resource, or of one tenant of it if it
    /// comes from a parent.
    pub(super) capacity: Q,
    pub(super) lease_length: D,
    pub(super) refresh_interval: D,
}

impl<Q: Quantity, D: Duration> Terms<Q, D> {
    /// Those of a resource with a capacity of its own.
    pub(super) fn of_config(config: &ResourceConfig<Q, D>) -> Self {
        Self {
            capacity: config.capacity(),
            lease_length: config.lease_length(),
            refresh_interval: config.refresh_interval(),
        }
    }

    /// Those under a lease from the parent: a grant ends when this lease does, or
    /// before. `None` if nothing is left of it.
    ///
    /// Source: Doorman design.md:512, 622 and simulation/algorithm.py:116-129;
    /// `docs/design/open-questions.md`, OQ-S36.
    pub(super) fn under<I: Timestamp<Duration = D>>(
        config: &ResourceConfig<Q, D>,
        now: I,
        lease: &ParentLease<Q, I>,
    ) -> Option<Self> {
        let left = lease.expiry.saturating_duration_since(now);
        let lease_length = config.lease_length().min(left);
        (lease_length > D::ZERO).then(|| Self {
            capacity: lease.capacity,
            lease_length,
            refresh_interval: config.refresh_interval().min(lease_length.mul_ratio(1, 2)),
        })
    }
}
