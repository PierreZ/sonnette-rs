//! What a node does, below one parent or below the roots of a ring.

use super::NodeConfig;
use super::config::NoWork;
use crate::client::inner::Inner;
use crate::{
    Allocator, Duration, GroupAlgorithm, Id, ParentLease, Pessimistic, Quantity, RefreshPolicy,
    Release, Request, ResourceConfig, Response, Ring, RingKey, Timestamp,
};
use core::num::NonZeroU64;
use std::collections::{BTreeMap, BTreeSet};

/// Who is asked for each resource.
pub(super) trait Parents<A, R> {
    /// `None` when there is nobody to ask.
    fn parent_of(&self, resource: &R) -> Option<&A>;
}

/// The same one for everything. It has no name.
#[derive(Clone, Copy, Debug)]
pub(super) struct OneParent;

impl<R> Parents<(), R> for OneParent {
    fn parent_of(&self, _resource: &R) -> Option<&()> {
        Some(&())
    }
}

impl<A: Id + RingKey, R: RingKey> Parents<A, R> for Ring<A> {
    fn parent_of(&self, resource: &R) -> Option<&A> {
        self.owner(resource)
    }
}

/// The state of a [`Node`](crate::Node) or of a [`RingNode`](crate::RingNode),
/// which document the methods.
///
/// The parents (`A`) are the roots that own the resources, by the list `S`.
#[derive(Debug)]
pub(super) struct Tier<S, A, C, T, R, Q, I, P>
where
    Q: Quantity,
    I: Timestamp,
{
    parents: S,
    below: Allocator<C, T, R, Q, I>,
    /// For each (tenant, resource) it has what [`sum_up`](Self::sum_up) saw last.
    above: Inner<A, C, T, R, Q, I, Pessimistic, P, NoWork>,
    started: I,
    /// The latest time seen.
    now: I,
    /// The resources that the parent is not asked for yet, and the time from which
    /// on it can be.
    listening: BTreeMap<R, I>,
}

impl<S, A, C, T, R, Q, I, P> Tier<S, A, C, T, R, Q, I, P>
where
    S: Parents<A, R>,
    A: Id,
    C: Id,
    T: Id,
    R: Id,
    Q: Quantity,
    I: Timestamp,
    P: RefreshPolicy<I>,
{
    pub(super) fn new(now: I, id: C, parents: S, config: NodeConfig<I::Duration, P>) -> Self {
        Self {
            parents,
            below: Allocator::new(now, crate::EqualWeights),
            above: Inner::new(id, config.0),
            started: now,
            now,
            listening: BTreeMap::new(),
        }
    }

    pub(super) fn parents(&self) -> &S {
        &self.parents
    }

    /// The leases stay, whoever granted them. A resource that gets another parent is
    /// new there.
    pub(super) fn set_parents(&mut self, now: I, parents: S) {
        let now = self.advance(now);
        self.parents = parents;
        let parent_of = |resource: &R| self.parents.parent_of(resource).cloned();
        self.above.set_owners(now, parent_of);
    }

    pub(super) fn set_resource(
        &mut self,
        now: I,
        resource: R,
        config: ResourceConfig<Q, I::Duration>,
    ) {
        let now = self.advance(now);
        if !self.below.has_resource(&resource) {
            let learning = config.learning_mode_duration();
            let listening = config.refresh_interval().min(learning);
            if listening > I::Duration::ZERO {
                let until = self.started.saturating_add(listening);
                self.listening.insert(resource.clone(), until);
            }
        }
        let config = config.with_capacity_from_parent();
        self.below.set_resource(now, resource, config);
    }

    pub(super) fn remove_resource(&mut self, resource: &R) {
        self.below.remove_resource(resource);
        self.above.forget_resource(resource);
        self.listening.remove(resource);
    }

    pub(super) fn set_group(
        &mut self,
        resources: impl IntoIterator<Item = R>,
        algorithm: Box<dyn GroupAlgorithm<Q>>,
    ) {
        self.below.set_group(resources, algorithm);
    }

    pub(super) fn remove_group(&mut self, resource: &R) {
        self.below.remove_group(resource);
    }

    pub(super) fn on_request(
        &mut self,
        now: I,
        request: &Request<C, T, R, Q>,
    ) -> Response<T, R, Q, I::Duration> {
        let now = self.advance(now);
        let response = self.below.on_request(now, request);
        let asked: BTreeSet<&R> = request.resources.iter().map(|it| &it.resource).collect();
        for resource in asked {
            self.sum_up(now, resource);
        }
        response
    }

    pub(super) fn on_release(&mut self, now: I, release: &Release<C, T, R>) {
        let now = self.advance(now);
        self.below.on_release(now, release);
        let released: BTreeSet<&R> = release.resources.iter().map(|it| &it.1).collect();
        for resource in released {
            self.sum_up(now, resource);
        }
    }

    pub(super) fn on_tick(&mut self, now: I) {
        let now = self.advance(now);
        self.below.on_tick(now);
        self.sum_up_all(now);
    }

    pub(super) fn poll(&mut self, now: I) -> Option<(A, Request<C, T, R, Q>)> {
        let now = self.advance(now);
        if self.next_poll(now)? > now {
            return None;
        }
        self.sum_up_all(now);
        let (parent, mut request) = self.above.poll(now)?;
        self.speak_for_all(now, &mut request);
        Some((parent, request))
    }

    pub(super) fn next_poll(&self, now: I) -> Option<I> {
        let now = self.now.max(now);
        let used = |resource: &R| {
            let status = self.below.status(now, resource);
            status.is_some_and(|status| status.leases > 0)
        };
        let listening = self.listening.iter().filter(|(resource, _)| used(resource));
        let heard = listening.filter_map(|(resource, until)| {
            // What was not asked for yet goes out as soon as no request waits there.
            let waits = self.above.waits_until(self.parents.parent_of(resource)?);
            Some(waits.map_or(now, |at| at.max(now)).max(*until))
        });
        self.above
            .next_poll(now)
            .into_iter()
            .chain(heard.min())
            .min()
    }

    pub(super) fn on_response(&mut self, now: I, response: &Response<T, R, Q, I::Duration>) {
        let now = self.advance(now);
        let below = &mut self.below;
        let parent = self.above.on_response(now, response, |grant, expiry| {
            let lease = ParentLease {
                capacity: grant.capacity,
                expiry,
                safe_capacity: grant.safe_capacity,
            };
            below.set_parent_lease(now, grant.tenant.clone(), &grant.resource, lease);
        });
        if let Some(parent) = parent {
            self.leave_out_unused(now, &parent);
        }
    }

    pub(super) fn on_send_failed(&mut self, now: I, seq: u64) {
        let now = self.advance(now);
        self.above.on_send_failed(now, seq);
    }

    pub(super) fn allocator(&self) -> &Allocator<C, T, R, Q, I> {
        &self.below
    }

    /// Takes the wants below of one resource as the demand at the parent. Not while the
    /// node listens: it has not heard everybody.
    ///
    /// Source: Doorman server.go:236-256; `docs/design/tree.md`, "What a node asks".
    fn sum_up(&mut self, now: I, resource: &R) {
        if let Some(until) = self.listening.get(resource) {
            if now < *until {
                return;
            }
            self.listening.remove(resource);
        }
        let mut sums = BTreeMap::new();
        self.below
            .for_each_lease(now, resource, |tenant, _, lease| {
                add(&mut sums, tenant, u128::from(lease.wants.to_units()));
            });
        let sums = sums.into_iter();
        let wants = sums
            .map(|(tenant, sum)| (tenant, Q::from_units_saturating(sum)))
            .collect();
        let parent = self.parents.parent_of(resource);
        self.above.replace_wants(now, parent, resource, &wants);
    }

    fn sum_up_all(&mut self, now: I) {
        let resources: Vec<R> = self.below.resources().cloned().collect();
        for resource in &resources {
            self.sum_up(now, resource);
        }
    }

    /// Completes a request with what a client does not have: how many clients each
    /// entry stands for, and as `has` the lease of the node, or what is claimed below
    /// if it has none.
    ///
    /// Source: Doorman doorman.proto:73-83; simulation/server_state_wrapper.py:305-334;
    /// `docs/design/tree.md`, "What a node asks" and "Restarts".
    fn speak_for_all(&self, now: I, request: &mut Request<C, T, R, Q>) {
        let mut claimed: BTreeMap<R, BTreeMap<T, u128>> = BTreeMap::new();
        let mut clients: BTreeMap<R, BTreeMap<T, u128>> = BTreeMap::new();
        for entry in &mut request.resources {
            let (tenant, resource) = (&entry.tenant, &entry.resource);
            if !clients.contains_key(resource) {
                let group = self.below.group(resource);
                let counts = self.clients_of(now, &group);
                clients.extend(group.into_iter().map(|member| (member, counts.clone())));
            }
            let count = clients.get(resource).and_then(|it| it.get(tenant));
            let count = count.map_or(0, |count| u64::try_from(*count).unwrap_or(u64::MAX));
            entry.clients = NonZeroU64::new(count).unwrap_or(NonZeroU64::MIN);

            let own = self.below.parent_lease(now, tenant, resource);
            entry.has = own.map(|lease| lease.capacity).or_else(|| {
                if !claimed.contains_key(resource) {
                    let mut sums = BTreeMap::new();
                    self.below
                        .for_each_lease(now, resource, |tenant, _, lease| {
                            add(&mut sums, tenant, u128::from(lease.has.to_units()));
                        });
                    claimed.insert(resource.clone(), sums);
                }
                let sum = *claimed.get(resource)?.get(tenant)?;
                (sum > 0).then(|| Q::from_units_saturating(sum))
            });
        }
    }

    /// How many clients of each tenant want something of any resource of a group. A
    /// node below counts for the largest number that it gave, as in the split.
    ///
    /// Source: Doorman doorman.proto:75 (`num_clients`);
    /// `docs/design/deviations.md`, D23; `docs/design/open-questions.md`, OQ-S39.
    fn clients_of(&self, now: I, group: &[R]) -> BTreeMap<T, u128> {
        let mut children: BTreeMap<(T, C), (bool, NonZeroU64)> = BTreeMap::new();
        for resource in group {
            self.below
                .for_each_lease(now, resource, |tenant, child, lease| {
                    let known = children
                        .entry((tenant.clone(), child.clone()))
                        .or_insert((false, lease.clients));
                    known.0 |= lease.wants > Q::ZERO;
                    known.1 = known.1.max(lease.clients);
                });
        }
        let mut counts = BTreeMap::new();
        for ((tenant, _), (wants, clients)) in &children {
            if *wants {
                add(&mut counts, tenant, u128::from(clients.get()));
            }
        }
        counts
    }

    /// This parent has just answered: it knows that nothing is wanted of these entries,
    /// and nothing below has them. It forgets them when they expire.
    ///
    /// Source: `docs/design/tree.md`, "When a node asks";
    /// `docs/design/open-questions.md`, OQ-S27 (no release).
    fn leave_out_unused(&mut self, now: I, parent: &A) {
        let mut idle: BTreeMap<R, BTreeSet<T>> = BTreeMap::new();
        for (tenant, resource) in self.above.asked_zero(parent) {
            let tenants = idle.entry(resource.clone()).or_default();
            tenants.insert(tenant.clone());
        }
        for (resource, mut tenants) in idle {
            self.below.for_each_lease(now, &resource, |tenant, _, _| {
                tenants.remove(tenant);
            });
            for tenant in tenants {
                self.above.remove(now, &tenant, &resource);
            }
        }
    }

    /// The latest time seen, `now` included (OQ-S12).
    fn advance(&mut self, now: I) -> I {
        self.now = self.now.max(now);
        self.now
    }
}

/// Adds to the sum of a tenant, and clones its identifier only for the first part.
fn add<T: Id>(sums: &mut BTreeMap<T, u128>, tenant: &T, part: u128) {
    if let Some(sum) = sums.get_mut(tenant) {
        *sum += part;
    } else {
        sums.insert(tenant.clone(), part);
    }
}
