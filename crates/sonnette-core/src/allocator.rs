//! The state machine that hands out the leases.

use crate::{
    Claim, Duration, EqualWeights, Grant, GroupAlgorithm, Id, LeaseChange, Quantity, Release,
    Request, ResourceConfig, ResourceRequest, Response, SavedLease, SavedResource, StoredLease,
    Timestamp, Weights, books::Books,
};
use core::num::NonZeroU64;
use group::{Group, GroupClaims, Groups};
use std::collections::BTreeMap;

/// Splits the capacity of each resource between the clients that ask for it.
///
/// It lives in memory only and starts empty. A program that wants its leases to
/// survive a restart saves what [`take_changes`](Self::take_changes) returns, and
/// gives it to the next allocator with [`take_over`](Self::take_over). It does nothing by itself: the
/// program passes in each message that arrives, with the time on its own
/// clock, and sends the [`Response`]. When a `now` is earlier than one seen
/// before, the latest one counts (`docs/design/open-questions.md`, OQ-S12).
///
/// The type parameters are the identifiers of clients (`C`), tenants (`T`)
/// and resources (`R`), the quantity (`Q`), the time (`I`) and the weights of
/// the tenants (`W`). With `()` as the tenant, the capacity is shared between
/// clients.
///
/// A new allocator does not know which leases an earlier one gave. So each
/// resource starts in learning mode: for one lease length, unless configured
/// otherwise, a client only gets back what it says it has, and a new client
/// gets zero (`docs/design/failover.md`).
///
/// Each resource is shared on its own, by the algorithm of its configuration,
/// unless [`set_group`](Self::set_group) says that several are decided
/// together.
///
/// Source: Doorman server.go:726-811 and resource.go:27-113; design.md:536-542;
/// `docs/design/lease-protocol.md`, "What the allocator does with a request";
/// `docs/design/deviations.md`, D1, D7 and D9.
#[derive(Debug)]
pub struct Allocator<C, T, R, Q, I, W = EqualWeights>
where
    Q: Quantity,
    I: Timestamp,
{
    weights: W,
    /// When the allocator was created. Doorman's `becameMasterAt`.
    started: I,
    /// The latest time seen.
    now: I,
    resources: BTreeMap<R, Resource<C, T, Q, I>>,
    groups: Groups<R, Q>,
    changes: Changes<C, T, R, Q, I::Duration>,
}

#[derive(Debug)]
struct Resource<C, T, Q: Quantity, I: Timestamp> {
    config: ResourceConfig<Q, I::Duration>,
    books: Books<(T, C), Q, I>,
    /// The last point of learning mode, or `None` if there is none.
    learning_until: Option<I>,
    /// Whether the changes say that learning mode is over.
    learned: bool,
}

/// The changes that nobody has taken yet, or `None` while they are not recorded.
#[derive(Debug)]
struct Changes<C, T, R, Q, D> {
    recorded: Option<ChangeList<C, T, R, Q, D>>,
}

type ChangeList<C, T, R, Q, D> = Vec<LeaseChange<C, T, R, Q, D>>;

impl<C, T, R: Id, Q, D> Changes<C, T, R, Q, D> {
    fn record(&mut self, change: impl FnOnce() -> LeaseChange<C, T, R, Q, D>) {
        if let Some(changes) = &mut self.recorded {
            changes.push(change());
        }
    }

    /// Drops the changes of a resource whose saved leases are not ours any more.
    fn forget(&mut self, resource: &R) {
        if let Some(changes) = &mut self.recorded {
            changes.retain(|change| change.resource() != resource);
        }
    }
}

/// What [`Allocator::status`] says about one resource.
///
/// The two sums are in units ([`Quantity::to_units`]), so they are exact.
///
/// Source: Doorman resource.go:168-188 (`ResourceStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResourceStatus<Q> {
    /// How much capacity is granted. Doorman resource.go:173-174.
    pub sum_has: u128,
    /// How much capacity the clients want. Doorman resource.go:175-176.
    pub sum_wants: u128,
    /// The number of leases, one per (tenant, client). Doorman
    /// resource.go:179-180; `docs/design/open-questions.md`, OQ-S15.
    pub leases: usize,
    /// The configured capacity. Doorman resource.go:177-178.
    pub capacity: Q,
    /// Whether the resource is in learning mode. Doorman
    /// resource.go:181-183.
    pub in_learning_mode: bool,
}

impl<C, T, R, Q, I, W> Allocator<C, T, R, Q, I, W>
where
    C: Id,
    T: Id,
    R: Id,
    Q: Quantity,
    I: Timestamp,
    W: Weights<T>,
{
    /// An allocator with no resource and no lease. The learning mode of every
    /// resource counts from `now`, also for one that is added later.
    ///
    /// Create a new one each time the program becomes the active allocator;
    /// never reuse the value of an earlier term.
    ///
    /// Source: Doorman server.go:439-456 (a new master starts empty) and
    /// 169-180 (`GetLearningModeEndTime`); `docs/design/failover.md`, "Which allocator is active".
    #[must_use]
    pub fn new(now: I, weights: W) -> Self {
        Self {
            weights,
            started: now,
            now,
            resources: BTreeMap::new(),
            groups: Groups::new(),
            changes: Changes { recorded: None },
        }
    }

    /// Adds a resource, or replaces its configuration.
    ///
    /// The leases of a resource that exists are kept, and the new
    /// configuration applies from the next decision. When the capacity goes
    /// down, what is out stays out until each client asks again. The end of
    /// learning mode is fixed when the resource is added: a new configuration
    /// does not move it.
    ///
    /// Source: Doorman server.go:188-219 and resource.go:115-125
    /// (`LoadConfig`), 142-166 (the end of learning mode); `docs/design/lease-protocol.md`, "Capacity that
    /// changes".
    pub fn set_resource(&mut self, now: I, resource: R, config: ResourceConfig<Q, I::Duration>) {
        self.advance(now);
        if let Some(known) = self.resources.get_mut(&resource) {
            known.config = config;
        } else {
            let duration = config.learning_mode_duration();
            let learning_until =
                (duration > I::Duration::ZERO).then(|| self.started.saturating_add(duration));
            self.changes.record(|| LeaseChange::Cleared {
                resource: resource.clone(),
            });
            if learning_until.is_none() {
                self.changes.record(|| LeaseChange::Learned {
                    resource: resource.clone(),
                });
            }
            let added = Resource {
                config,
                books: Books::new(),
                learning_until,
                learned: learning_until.is_none(),
            };
            self.resources.insert(resource, added);
        }
    }

    /// Takes over a resource from another allocator, with what is known of its
    /// leases. If this allocator has the resource already, `saved` replaces its
    /// leases.
    ///
    /// Each saved lease counts from `now`, for its whole length. So pass a `now`
    /// at which no other allocator can grant any more: read the clock **after**
    /// the load.
    ///
    /// If `saved` is complete, the algorithm runs from the first request on. If
    /// not, the resource is in learning mode, which counts from `now` and not from
    /// the creation of this allocator. It lasts as long as configured, and at
    /// least as long as a lease: that of the configuration, and each one in
    /// `saved`. If another allocator may have granted longer leases that are not
    /// in `saved`, configure a longer learning mode.
    ///
    /// Without a storage, `SavedResource::default()` is right for a resource that
    /// moves between allocators.
    ///
    /// Source: Doorman server.go:439-456 (a new master); `docs/design/failover.md`,
    /// "Stored leases" and "A resource that moves in a ring";
    /// `docs/design/deviations.md`, D33.
    pub fn take_over(
        &mut self,
        now: I,
        resource: R,
        config: ResourceConfig<Q, I::Duration>,
        saved: SavedResource<C, T, Q, I::Duration>,
    ) {
        let now = self.advance(now);
        self.changes.forget(&resource);
        if !saved.complete {
            let name = resource.clone();
            self.changes.record(|| {
                if saved.leases.is_empty() {
                    LeaseChange::Cleared { resource: name }
                } else {
                    LeaseChange::Learning { resource: name }
                }
            });
        }
        let mut books = Books::new();
        let mut learning = config.learning_mode_duration().max(config.lease_length());
        for saved in saved.leases {
            learning = learning.max(saved.lease_length);
            let lease = StoredLease {
                has: saved.has,
                wants: saved.wants,
                clients: saved.clients,
                expiry: now.saturating_add(saved.lease_length),
                refresh_interval: config.refresh_interval(),
            };
            books.assign((saved.tenant, saved.client), lease, saved.lease_length);
        }
        let taken = Resource {
            config,
            books,
            learning_until: (!saved.complete).then(|| now.saturating_add(learning)),
            learned: saved.complete,
        };
        self.resources.insert(resource, taken);
    }

    /// Stops serving a resource that another allocator takes over, and returns
    /// its configuration. Requests for it get no grant.
    ///
    /// Its leases are still out, and they are not this allocator's any more: no
    /// change says that they are gone, and the changes of this resource that
    /// nobody has taken yet are dropped. The resource stays in its group, for the
    /// case that it comes back.
    ///
    /// Source: Doorman server.go:444-452 (a master that loses drops its state);
    /// `docs/design/ring.md`, "The old owner"; `docs/design/deviations.md`, D33.
    pub fn give_up(&mut self, resource: &R) -> Option<ResourceConfig<Q, I::Duration>> {
        let given_up = self.resources.remove(resource)?;
        self.changes.forget(resource);
        Some(given_up.config)
    }

    /// From now on, records what changes in the leases, for a program that saves
    /// them. Take the changes regularly: they are kept until then.
    ///
    /// Call it before the first resource is added: what changed before is not
    /// recorded.
    ///
    /// Source: `docs/design/deviations.md`, D33.
    pub fn record_changes(&mut self) {
        self.changes.recorded.get_or_insert_default();
    }

    /// What changed since the last call, in order. Empty unless
    /// [`record_changes`](Self::record_changes) was called.
    ///
    /// A refresh that gives the same capacity for the same wants is no change.
    ///
    /// Source: `docs/design/deviations.md`, D33; `docs/design/failover.md`, "What
    /// is saved".
    pub fn take_changes(&mut self) -> Vec<LeaseChange<C, T, R, Q, I::Duration>> {
        match &mut self.changes.recorded {
            Some(changes) => core::mem::take(changes),
            None => Vec::new(),
        }
    }

    /// Forgets a resource and its leases. Requests for it get no grant. If it
    /// was in a group, it leaves it, and is on its own if it is added again.
    ///
    /// The clients still use their leases until these expire: a resource that
    /// is added again before that can be granted twice, because its learning
    /// mode still counts from the creation of the allocator. For a resource that
    /// goes to another allocator, or that comes back, see
    /// [`give_up`](Self::give_up) and [`take_over`](Self::take_over).
    ///
    /// Source: `docs/design/deviations.md`, D9;
    /// `docs/design/open-questions.md`, OQ-S33.
    pub fn remove_resource(&mut self, resource: &R) {
        if self.resources.remove(resource).is_some() {
            self.changes.record(|| LeaseChange::Cleared {
                resource: resource.clone(),
            });
        }
        self.groups.leave(resource);
    }

    /// The resources that are decided together with `resource`, itself included,
    /// in order. Some may not be configured. Without a group, only itself.
    ///
    /// Source: `docs/design/dimensions.md`, "In the allocator".
    pub fn group(&self, resource: &R) -> Vec<R> {
        match self.groups.of(resource) {
            Some(group) => group.members.iter().cloned().collect(),
            None => vec![resource.clone()],
        }
    }

    /// Decides these resources together, with `algorithm`, for example
    /// [`Drf`](crate::Drf). It is right for resources that the same work
    /// uses, such as writes and bytes.
    ///
    /// The leases are kept, and the group applies from the next decision. A
    /// group shares its algorithm only: each resource keeps its capacity, its
    /// lease length and its learning mode, but the
    /// [`Algorithm`](crate::Algorithm) of its configuration is not used while
    /// it is in the group.
    ///
    /// A resource that is in another group leaves that one. One that is not
    /// configured does not count until it is.
    ///
    /// ```
    /// use sonnette_core::{
    ///     Allocator, Drf, EqualWeights, FairShare, Nanos, NanosDuration, ResourceConfig,
    /// };
    ///
    /// let now = Nanos(0);
    /// let mut allocator: Allocator<u32, &str, &str, u64, Nanos> =
    ///     Allocator::new(now, EqualWeights);
    /// for (resource, capacity) in [("writes", 1_000), ("bytes", 10_000_000)] {
    ///     let (lease, refresh) = (NanosDuration::from_secs(60), NanosDuration::from_secs(16));
    ///     let config = ResourceConfig::new(capacity, Box::new(FairShare), lease, refresh)?;
    ///     allocator.set_resource(now, resource, config);
    /// }
    /// allocator.set_group(["writes", "bytes"], Box::new(Drf));
    /// # Ok::<(), sonnette_core::ConfigError>(())
    /// ```
    ///
    /// Source: UCB/EECS-2011-18, §4 and §6.1; `docs/design/dimensions.md`, "In
    /// the allocator"; `docs/design/open-questions.md`, OQ-S33.
    pub fn set_group(
        &mut self,
        resources: impl IntoIterator<Item = R>,
        algorithm: Box<dyn GroupAlgorithm<Q>>,
    ) {
        self.groups.set(resources.into_iter().collect(), algorithm);
    }

    /// Ends the group that `resource` is in: from the next decision, each of
    /// its resources is on its own again, with the algorithm of its
    /// configuration. Does nothing if there is no such group.
    ///
    /// Source: `docs/design/dimensions.md`, "In the allocator";
    /// `docs/design/open-questions.md`, OQ-S33.
    pub fn remove_group(&mut self, resource: &R) {
        self.groups.dissolve(resource);
    }

    /// Replaces the weights of the tenants. The leases are kept, and the new
    /// weights apply from the next decision, as a new capacity does. The books
    /// stay within the capacity: a tenant whose share grows gets the rest once
    /// the others have asked again.
    ///
    /// Source: Doorman server.go:188-219 (`LoadConfig`);
    /// `docs/design/deviations.md`, D13; `docs/design/lease-protocol.md`,
    /// "Capacity that changes".
    pub fn set_weights(&mut self, weights: W) {
        self.weights = weights;
    }

    /// Decides how much the client may use of each resource that it asks for,
    /// and records it.
    ///
    /// The entries are handled one after the other. An entry for a resource
    /// that is not configured gets no grant. A client may get less than its
    /// share while others still hold the capacity; it gets the rest when it
    /// asks again. In learning mode a client gets exactly its `has`, or zero
    /// without one, whatever the capacity and the algorithm.
    ///
    /// For a resource in a group, the entries that the request has for the same
    /// tenant count from the first one on. For a resource of the group that
    /// the request does not name, the last known wants count.
    ///
    /// The cost of an entry grows with the number of leases of its resource, or
    /// of all the resources of its group.
    ///
    /// Source: Doorman server.go:726-811 (`GetCapacity`) and
    /// resource.go:81-113; `docs/design/lease-protocol.md`, "What the
    /// allocator does with a request"; `docs/design/dimensions.md`, "In the
    /// allocator".
    pub fn on_request(
        &mut self,
        now: I,
        request: &Request<C, T, R, Q>,
    ) -> Response<T, R, Q, I::Duration> {
        let now = self.advance(now);
        let mut grants = Vec::with_capacity(request.resources.len());
        for entry in &request.resources {
            let key = (entry.tenant.clone(), request.client.clone());
            let group = self.groups.of(&entry.resource);
            for name in group.iter().flat_map(|group| &group.members) {
                if let Some(member) = self.resources.get_mut(name) {
                    member.clean(now, name, &mut self.changes);
                }
            }
            let share = group.map(|group| self.group_share(group, &key, request, entry));
            let Some(resource) = self.resources.get_mut(&entry.resource) else {
                continue;
            };
            resource.clean(now, &entry.resource, &mut self.changes);
            let changes = &mut self.changes;
            let capacity = resource.decide(now, &self.weights, key, entry, share, changes);
            grants.push(Grant {
                tenant: entry.tenant.clone(),
                resource: entry.resource.clone(),
                capacity,
                lease_length: resource.config.lease_length(),
                refresh_interval: resource.config.refresh_interval(),
                safe_capacity: Some(resource.safe_capacity()),
            });
        }
        Response {
            seq: request.seq,
            grants,
        }
    }

    /// Forgets the leases that a client gives back, at once.
    ///
    /// Source: Doorman server.go:663-708 (`ReleaseCapacity`);
    /// design.md:544-546.
    pub fn on_release(&mut self, now: I, release: &Release<C, T, R>) {
        self.advance(now);
        for (tenant, name) in &release.resources {
            if let Some(resource) = self.resources.get_mut(name) {
                let key = (tenant.clone(), release.client.clone());
                if resource.books.release(&key) {
                    self.changes.record(|| gone(name, key));
                }
            }
        }
    }

    /// Removes the expired leases of every resource.
    ///
    /// It is optional and changes no decision, because
    /// [`on_request`](Self::on_request) cleans the resources that it touches.
    /// It frees the memory of a resource that nobody asks for any more.
    ///
    /// Source: Doorman design.md:513; `docs/design/deviations.md`, D15.
    pub fn on_tick(&mut self, now: I) {
        let now = self.advance(now);
        for (name, resource) in &mut self.resources {
            resource.clean(now, name, &mut self.changes);
        }
    }

    /// What is out for a resource at `now`, or `None` if it is not
    /// configured. The leases that have expired do not count.
    ///
    /// Source: Doorman resource.go:190-204 (`Status`);
    /// `docs/design/open-questions.md`, OQ-S24.
    #[must_use]
    pub fn status(&self, now: I, resource: &R) -> Option<ResourceStatus<Q>> {
        let now = now.max(self.now);
        let resource = self.resources.get(resource)?;
        let mut status = ResourceStatus {
            sum_has: 0,
            sum_wants: 0,
            leases: 0,
            capacity: resource.config.capacity(),
            in_learning_mode: resource.is_learning(now),
        };
        for (_, lease) in resource.books.iter() {
            if now <= lease.expiry {
                status.sum_has += u128::from(lease.has.to_units());
                status.sum_wants += u128::from(lease.wants.to_units());
                status.leases += 1;
            }
        }
        Some(status)
    }

    /// Whether this resource is configured, so that a request for it gets a grant.
    ///
    /// Source: Doorman server.go:726-811 (`GetCapacity`);
    /// `docs/design/deviations.md`, D9.
    pub fn has_resource(&self, resource: &R) -> bool {
        self.resources.contains_key(resource)
    }

    /// The configured resources, in order.
    ///
    /// Source: Doorman server.go:930-945 (`Status`, which lists them);
    /// `docs/design/deviations.md`, D16.
    pub fn resources(&self) -> impl Iterator<Item = &R> {
        self.resources.keys()
    }

    /// Calls `f` for each lease of a resource that is valid at `now`, in the
    /// order of the tenants and then of the clients. The sums over them are
    /// those of [`status`](Self::status). It calls nothing for a resource that
    /// is not configured.
    ///
    /// Source: Doorman resource.go:205-210 and store.go:38-61
    /// (`ResourceLeaseStatus`); `docs/design/deviations.md`, D16;
    /// `docs/design/open-questions.md`, OQ-S24.
    pub fn for_each_lease(
        &self,
        now: I,
        resource: &R,
        mut f: impl FnMut(&T, &C, &StoredLease<Q, I>),
    ) {
        let now = now.max(self.now);
        let Some(resource) = self.resources.get(resource) else {
            return;
        };
        for ((tenant, client), lease) in resource.books.iter() {
            if now <= lease.expiry {
                f(tenant, client, lease);
            }
        }
    }

    /// The share of `key` for `entry`, when the resources of `group` are
    /// decided together.
    ///
    /// Source: `docs/design/dimensions.md`, "In the allocator".
    fn group_share(
        &self,
        group: &Group<R, Q>,
        key: &(T, C),
        request: &Request<C, T, R, Q>,
        entry: &ResourceRequest<T, R, Q>,
    ) -> Q {
        let members: Vec<_> = group
            .members
            .iter()
            .filter_map(|name| Some((name, self.resources.get(name)?)))
            .collect();
        let mut claims = GroupClaims::new(key, members.len());
        for (position, &(name, resource)) in members.iter().enumerate() {
            for (other, lease) in resource.books.iter() {
                if other != key {
                    claims.add(position, other, lease.wants);
                }
            }
            let wants = if *name == entry.resource {
                entry.wants
            } else {
                // The last entry is the one that stays in the books.
                let named = |other: &&ResourceRequest<T, R, Q>| {
                    other.tenant == key.0 && other.resource == *name
                };
                let named = request.resources.iter().rev().find(named);
                let known = || resource.books.get(key).map(|lease| lease.wants);
                named
                    .map(|other| other.wants)
                    .or_else(known)
                    .unwrap_or(Q::ZERO)
            };
            claims.add(position, key, wants);
        }
        let capacities: Vec<Q> = members
            .iter()
            .map(|(_, resource)| resource.config.capacity())
            .collect();
        let shares = claims.shares(&*group.algorithm, &self.weights, &capacities);
        let position = members
            .iter()
            .position(|(name, _)| **name == entry.resource);
        position.map_or(Q::ZERO, |position| shares[position])
    }

    /// The latest time seen, `now` included (OQ-S12).
    fn advance(&mut self, now: I) -> I {
        self.now = self.now.max(now);
        self.now
    }
}

/// The lease of `key` on `resource` has ended.
fn gone<C, T, R: Id, Q, D>(resource: &R, (tenant, client): (T, C)) -> LeaseChange<C, T, R, Q, D> {
    LeaseChange::Gone {
        resource: resource.clone(),
        tenant,
        client,
    }
}

impl<C: Id, T: Id, Q: Quantity, I: Timestamp> Resource<C, T, Q, I> {
    /// Whether the resource is in learning mode at `now`. The last point is
    /// included, because a lease is still valid at its expiry.
    ///
    /// Source: Doorman resource.go:108; `docs/design/deviations.md`, D17.
    fn is_learning(&self, now: I) -> bool {
        self.learning_until.is_some_and(|until| now <= until)
    }

    /// Removes the leases that have expired at `now`, and says when learning mode
    /// is over: from then on the books have every lease that can be out.
    ///
    /// Source: Doorman store.go:169-181; `docs/design/failover.md`, "What is
    /// saved".
    fn clean<R: Id>(&mut self, now: I, name: &R, changes: &mut Changes<C, T, R, Q, I::Duration>) {
        self.books
            .clean(now, |key| changes.record(|| gone(name, key)));
        if !self.learned && !self.is_learning(now) {
            self.learned = true;
            changes.record(|| LeaseChange::Learned {
                resource: name.clone(),
            });
        }
    }

    /// Computes the grant of one client and records it. `group_share` is its
    /// share when the resource is in a group.
    ///
    /// Source: Doorman resource.go:100-113 (`Decide`) and algorithm.go:295-302
    /// (`Learn`).
    fn decide<R: Id>(
        &mut self,
        now: I,
        weights: &impl Weights<T>,
        key: (T, C),
        entry: &ResourceRequest<T, R, Q>,
        group_share: Option<Q>,
        changes: &mut Changes<C, T, R, Q, I::Duration>,
    ) -> Q {
        let wants = entry.wants;
        let has = if self.is_learning(now) {
            entry.has.unwrap_or(Q::ZERO)
        } else if let Some(share) = group_share {
            share.min(self.available(&key))
        } else if self.config.algorithm().respects_capacity() {
            let share = self.share(weights, &key, wants);
            share.min(self.available(&key))
        } else {
            let alone = Claim {
                wants,
                weight: NonZeroU64::MIN,
            };
            let algorithm = self.config.algorithm();
            algorithm.share(self.config.capacity(), &[alone], 0)
        };
        let length = self.config.lease_length();
        let lease = StoredLease {
            has,
            wants,
            clients: NonZeroU64::MIN,
            expiry: now.saturating_add(length),
            refresh_interval: self.config.refresh_interval(),
        };
        if self.books.assign(key.clone(), lease, length) {
            changes.record(|| LeaseChange::Set {
                resource: entry.resource.clone(),
                lease: SavedLease {
                    tenant: key.0,
                    client: key.1,
                    has,
                    wants,
                    clients: lease.clients,
                    lease_length: length,
                },
            });
        }
        has
    }

    /// The share of `key` if it wants `wants`: the capacity is split between
    /// the tenants, then the part of its tenant between the tenant's clients.
    ///
    /// Source: `docs/design/algorithms.md`, "Two levels";
    /// `docs/design/deviations.md`, D7.
    fn share(&self, weights: &impl Weights<T>, key: &(T, C), wants: Q) -> Q {
        let mut claims = Claims::new(key);
        let mut pending = true;
        for (other, lease) in self.books.iter() {
            // The new wants of the requester, at its place in the key order.
            if pending && other >= key {
                claims.add(key, wants);
                pending = false;
            }
            if other != key {
                claims.add(other, lease.wants);
            }
        }
        if pending {
            claims.add(key, wants);
        }

        let algorithm = self.config.algorithm();
        let tenants: Vec<Claim<Q>> = claims
            .tenants
            .iter()
            .map(|(tenant, wants)| Claim {
                wants: Q::from_units_saturating(*wants),
                weight: weights.weight(tenant),
            })
            .collect();
        let of_tenant = algorithm.share(self.config.capacity(), &tenants, claims.tenant);
        algorithm.share(of_tenant, &claims.clients, claims.client)
    }

    /// What the clients other than `key` leave of the capacity.
    ///
    /// Source: Doorman algorithm.go:120, 239; `docs/design/deviations.md`, D8.
    fn available(&self, key: &(T, C)) -> Q {
        let own = self.books.get(key).map_or(0, |lease| lease.has.to_units());
        let others = self.books.sum_has() - u128::from(own);
        let capacity = u128::from(self.config.capacity().to_units());
        Q::from_units_saturating(capacity.saturating_sub(others))
    }

    /// The configured safe capacity, or an equal part of the capacity for
    /// each lease. There is at least one: that of the client that asks.
    ///
    /// Source: Doorman resource.go:81-96 (`SetSafeCapacity`);
    /// `docs/design/open-questions.md`, OQ-S15.
    fn safe_capacity(&self) -> Q {
        self.config.safe_capacity().unwrap_or_else(|| {
            let leases = self.books.len() as u128;
            self.config.capacity().mul_ratio(1, leases)
        })
    }
}

/// The claims of both levels, built from the leases in key order.
struct Claims<'a, C, T, Q> {
    requester: &'a (T, C),
    /// Each tenant with the sum of the wants of its clients, in units.
    tenants: Vec<(T, u128)>,
    /// The position of the requester's tenant.
    tenant: usize,
    /// The clients of the requester's tenant.
    clients: Vec<Claim<Q>>,
    /// The position of the requester.
    client: usize,
}

impl<'a, C: Id, T: Id, Q: Quantity> Claims<'a, C, T, Q> {
    fn new(requester: &'a (T, C)) -> Self {
        Self {
            requester,
            tenants: Vec::new(),
            tenant: 0,
            clients: Vec::new(),
            client: 0,
        }
    }

    /// Adds the claim of `key`, which comes after all those added before.
    fn add(&mut self, key: &(T, C), wants: Q) {
        let units = u128::from(wants.to_units());
        match self.tenants.last_mut() {
            Some((tenant, sum)) if *tenant == key.0 => *sum += units,
            _ => self.tenants.push((key.0.clone(), units)),
        }
        if key.0 == self.requester.0 {
            if key.1 == self.requester.1 {
                self.tenant = self.tenants.len() - 1;
                self.client = self.clients.len();
            }
            self.clients.push(Claim {
                wants,
                weight: NonZeroU64::MIN,
            });
        }
    }
}

mod group;
#[cfg(test)]
mod tests;
