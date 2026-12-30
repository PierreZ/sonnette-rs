//! The resources that are decided together, and the claims on them.

use crate::{GroupAlgorithm, GroupClaim, Id, Quantity, Weights};
use core::num::NonZeroU64;
use std::collections::{BTreeMap, BTreeSet};

/// The resource groups. A resource is in one at most.
///
/// Source: `docs/design/dimensions.md`, "Dominant Resource Fairness".
#[derive(Debug)]
pub(super) struct Groups<R, Q> {
    /// None is empty.
    by_number: BTreeMap<u64, Group<R, Q>>,
    /// The number of the group of each resource that is in one.
    group_of: BTreeMap<R, u64>,
    next: u64,
}

/// Resources that are decided together. Some may not be configured.
#[derive(Debug)]
pub(super) struct Group<R, Q> {
    pub(super) members: BTreeSet<R>,
    pub(super) algorithm: Box<dyn GroupAlgorithm<Q>>,
}

impl<R: Id, Q: Quantity> Groups<R, Q> {
    pub(super) fn new() -> Self {
        Self {
            by_number: BTreeMap::new(),
            group_of: BTreeMap::new(),
            next: 0,
        }
    }

    pub(super) fn of(&self, resource: &R) -> Option<&Group<R, Q>> {
        let number = self.group_of.get(resource)?;
        self.by_number.get(number)
    }

    /// Makes a group of `members`, which leave the groups they are in.
    pub(super) fn set(&mut self, members: BTreeSet<R>, algorithm: Box<dyn GroupAlgorithm<Q>>) {
        for member in &members {
            self.leave(member);
        }
        if members.is_empty() {
            return;
        }
        let number = self.next;
        self.next += 1;
        for member in &members {
            self.group_of.insert(member.clone(), number);
        }
        self.by_number.insert(number, Group { members, algorithm });
    }

    /// Takes one resource out of its group.
    pub(super) fn leave(&mut self, resource: &R) {
        let Some(number) = self.group_of.remove(resource) else {
            return;
        };
        if let Some(group) = self.by_number.get_mut(&number) {
            group.members.remove(resource);
            if group.members.is_empty() {
                self.by_number.remove(&number);
            }
        }
    }

    /// Takes every resource out of the group of `resource`.
    pub(super) fn dissolve(&mut self, resource: &R) {
        let number = self.group_of.get(resource);
        if let Some(group) = number.and_then(|number| self.by_number.remove(number)) {
            for member in &group.members {
                self.group_of.remove(member);
            }
        }
    }
}

/// The claims of both levels on a group, as `Claims` has them for one
/// resource.
pub(super) struct GroupClaims<'a, C, T, Q> {
    requester: &'a (T, C),
    /// The number of resources.
    size: usize,
    /// For each tenant, the sums of the wants of its clients, in units.
    tenants: BTreeMap<T, Vec<u128>>,
    /// The wants of each client of the requester's tenant.
    clients: BTreeMap<C, Vec<Q>>,
}

impl<'a, C: Id, T: Id, Q: Quantity> GroupClaims<'a, C, T, Q> {
    pub(super) fn new(requester: &'a (T, C), size: usize) -> Self {
        Self {
            requester,
            size,
            tenants: BTreeMap::new(),
            clients: BTreeMap::new(),
        }
    }

    /// Adds what `key` wants of the resource at `position`. At most once for
    /// each key and position, in any order.
    pub(super) fn add(&mut self, position: usize, key: &(T, C), wants: Q) {
        // Most leases are of a known tenant, so its identifier is cloned only
        // for the first one.
        if !self.tenants.contains_key(&key.0) {
            self.tenants.insert(key.0.clone(), vec![0; self.size]);
        }
        if let Some(sums) = self.tenants.get_mut(&key.0) {
            sums[position] += u128::from(wants.to_units());
        }
        if key.0 == self.requester.0 {
            let clients = self.clients.entry(key.1.clone());
            clients.or_insert_with(|| vec![Q::ZERO; self.size])[position] = wants;
        }
    }

    /// The shares of the requester, one per resource: the capacities are split
    /// between the tenants, then the part of its tenant between the tenant's
    /// clients.
    ///
    /// Source: `docs/design/dimensions.md`, "The clients of a tenant";
    /// `docs/design/deviations.md`, D18.
    pub(super) fn shares(
        self,
        algorithm: &dyn GroupAlgorithm<Q>,
        weights: &impl Weights<T>,
        capacities: &[Q],
    ) -> Vec<Q> {
        // The position is the number of keys before: the claims are in key
        // order.
        let tenant = self.tenants.range(..&self.requester.0).count();
        let client = self.clients.range(..&self.requester.1).count();
        let tenants: Vec<GroupClaim<Q>> = self
            .tenants
            .into_iter()
            .map(|(tenant, sums)| GroupClaim {
                weight: weights.weight(&tenant),
                wants: sums.into_iter().map(Q::from_units_saturating).collect(),
            })
            .collect();
        let clients: Vec<GroupClaim<Q>> = self
            .clients
            .into_values()
            .map(|wants| GroupClaim {
                wants,
                weight: NonZeroU64::MIN,
            })
            .collect();
        let of_tenant = algorithm.shares(capacities, &tenants, tenant);
        algorithm.shares(&of_tenant, &clients, client)
    }
}
