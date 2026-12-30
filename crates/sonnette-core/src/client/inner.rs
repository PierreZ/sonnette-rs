//! What a client does, for one allocator or for several.

use super::entry::Entry;
use super::{ClientConfig, Lease};
use crate::{
    DemandChange, FallbackPolicy, Grant, Id, Limit, LocalLimiter, Quantity, RefreshPolicy,
    RefreshState, Refusal, Release, Request, ResourceRequest, Response, Timestamp,
};
use core::num::NonZeroU64;
use std::collections::{BTreeMap, BTreeSet};

/// The state of a [`Client`](crate::Client) or of a
/// [`RingClient`](crate::RingClient), which document the methods.
///
/// Each entry has an owner, one of the allocators `A`. What goes on with one of
/// them is in its [`Link`]; the rest is of the whole client
/// (`docs/design/ring.md`, "The client").
#[derive(Debug)]
pub(super) struct Inner<A, C, T, R, Q, I: Timestamp, F, P, L> {
    id: C,
    config: ClientConfig<I::Duration, F, P, L>,
    /// The latest time seen.
    last: Option<I>,
    /// No tenant without a resource.
    entries: Entries<T, R, Entry<A, Q, I, L>>,
    /// Over all allocators, so that a number is used once (OQ-S57).
    next_seq: u64,
    /// One for each allocator that owns an entry, at least.
    links: BTreeMap<A, Link<I>>,
}

/// By tenant, so that a lookup clones no identifier.
type Entries<T, R, E> = BTreeMap<T, BTreeMap<R, E>>;

/// The requests to one allocator.
#[derive(Debug)]
struct Link<I: Timestamp> {
    /// The request that waits for its answer.
    waiting: Option<Waiting<I>>,
    last_request: Option<I>,
    last_response: Option<I>,
    /// The smallest one of the grants held after the last response. `None` if there
    /// was none for something that the client had asked for.
    refresh_interval: Option<I::Duration>,
    /// In a row, since the last response.
    failures: u32,
    last_failure: Option<I>,
}

#[derive(Clone, Copy, Debug)]
struct Waiting<I> {
    seq: u64,
    sent: I,
    /// The request has failed from this time on.
    deadline: I,
}

impl<I: Timestamp> Link<I> {
    fn new() -> Self {
        Self {
            waiting: None,
            last_request: None,
            last_response: None,
            refresh_interval: None,
            failures: 0,
            last_failure: None,
        }
    }

    /// Counts the failure at the deadline and not at `now`, so that the retry
    /// does not depend on when the program calls.
    fn fail_on_timeout(&mut self, now: I) {
        if let Some(waiting) = self.waiting.filter(|waiting| waiting.deadline <= now) {
            self.fail(waiting.deadline);
        }
    }

    fn fail(&mut self, at: I) {
        self.waiting = None;
        self.failures = self.failures.saturating_add(1);
        self.last_failure = Some(at);
    }

    fn is_waiting_for(&self, seq: u64) -> bool {
        self.waiting.is_some_and(|waiting| waiting.seq == seq)
    }

    /// Without what the entries say.
    fn refresh_state(&self, now: I) -> RefreshState<I> {
        RefreshState {
            now,
            last_request: self.last_request,
            last_response: self.last_response,
            refresh_interval: self.refresh_interval,
            failures: self.failures,
            last_failure: self.last_failure,
            resource_added: false,
            demand_change: DemandChange::NONE,
        }
    }
}

impl<A, C, T, R, Q, I, F, P, L> Inner<A, C, T, R, Q, I, F, P, L>
where
    A: Id,
    C: Id,
    T: Id,
    R: Id,
    Q: Quantity,
    I: Timestamp,
    F: FallbackPolicy<Q>,
    P: RefreshPolicy<I>,
    L: LocalLimiter<Q, I> + Clone,
{
    pub(super) fn new(id: C, config: ClientConfig<I::Duration, F, P, L>) -> Self {
        Self {
            id,
            last: None,
            entries: BTreeMap::new(),
            next_seq: config.first_seq,
            links: BTreeMap::new(),
            config,
        }
    }

    /// Without an `owner`, the client asks nobody for this resource.
    pub(super) fn add(
        &mut self,
        now: I,
        owner: Option<A>,
        tenant: T,
        resource: R,
        wants: Q,
    ) -> bool {
        let now = self.advance(now);
        let resources = self.entries.entry(tenant).or_default();
        if resources.contains_key(&resource) {
            return false;
        }
        if let Some(owner) = &owner {
            self.links.entry(owner.clone()).or_insert_with(Link::new);
        }
        let limiter = self.config.limiter.clone();
        let entry = Entry::new(now, owner, wants, limiter, &self.config.fallback);
        resources.insert(resource, entry);
        true
    }

    /// Gives each resource its owner by a new list. One that moves keeps its
    /// lease and its limiter, and is new for its new owner. An allocator that
    /// owns nothing any more is forgotten, with the request that waits there.
    ///
    /// Source: `docs/design/ring.md`, "The client".
    pub(super) fn set_owners(&mut self, now: I, owner_of: impl Fn(&R) -> Option<A>) {
        self.advance(now);
        let mut before = core::mem::take(&mut self.links);
        for (resource, entry) in self.entries.values_mut().flatten() {
            let owner = owner_of(resource);
            if entry.owner != owner {
                entry.owner = owner;
                entry.asked = None;
            }
            let Some(owner) = &entry.owner else { continue };
            if !self.links.contains_key(owner) {
                let link = before.remove(owner).unwrap_or_else(Link::new);
                self.links.insert(owner.clone(), link);
            }
        }
    }

    pub(super) fn set_wants(&mut self, now: I, tenant: &T, resource: &R, wants: Q) {
        let now = self.advance(now);
        if let Some(entry) = find(&mut self.entries, tenant, resource) {
            entry.set_wants(now, wants, &self.config.fallback);
        }
    }

    /// Gives every tenant the demand that `wants` has for this resource: one that
    /// is not in it wants zero, and a new one is added.
    ///
    /// Source: `docs/design/tree.md`, "What a node asks".
    pub(super) fn replace_wants(
        &mut self,
        now: I,
        owner: Option<&A>,
        resource: &R,
        wants: &BTreeMap<T, Q>,
    ) {
        let now = self.advance(now);
        for (tenant, resources) in &mut self.entries {
            if let Some(entry) = resources.get_mut(resource) {
                let wants = wants.get(tenant).copied().unwrap_or(Q::ZERO);
                entry.set_wants(now, wants, &self.config.fallback);
            }
        }
        for (tenant, wants) in wants {
            if find(&mut self.entries, tenant, resource).is_none() {
                let (tenant, resource) = (tenant.clone(), resource.clone());
                self.add(now, owner.cloned(), tenant, resource, *wants);
            }
        }
    }

    /// Stops using a resource for every tenant, with no release.
    pub(super) fn forget_resource(&mut self, resource: &R) {
        self.entries.retain(|_, resources| {
            resources.remove(resource);
            !resources.is_empty()
        });
    }

    /// What the last request to this owner asked zero of, and still wants none.
    pub(super) fn asked_zero(&self, owner: &A) -> impl Iterator<Item = (&T, &R)> {
        let zero = move |entry: &Entry<A, Q, I, L>| {
            let asked = entry.asked == Some(Q::ZERO) && entry.wants == Q::ZERO;
            asked && entry.owner.as_ref() == Some(owner)
        };
        self.entries.iter().flat_map(move |(tenant, resources)| {
            let idle = resources.iter().filter(move |(_, entry)| zero(entry));
            idle.map(move |(resource, _)| (tenant, resource))
        })
    }

    /// When the request that waits for an answer from this owner fails.
    pub(super) fn waits_until(&self, owner: &A) -> Option<I> {
        let waiting = self.links.get(owner)?.waiting?;
        Some(waiting.deadline)
    }

    /// The release, and the owner to send it to.
    pub(super) fn remove(
        &mut self,
        now: I,
        tenant: &T,
        resource: &R,
    ) -> Option<(Option<A>, Release<C, T, R>)> {
        self.advance(now);
        let resources = self.entries.get_mut(tenant)?;
        let (resource, entry) = resources.remove_entry(resource)?;
        if resources.is_empty() {
            self.entries.remove(tenant);
        }
        let release = Release {
            client: self.id.clone(),
            resources: vec![(tenant.clone(), resource)],
        };
        Some((entry.owner, release))
    }

    pub(super) fn poll(&mut self, now: I) -> Option<(A, Request<C, T, R, Q>)> {
        let now = self.advance(now);
        self.fail_on_timeout(now);
        let states = self.refresh_states(now);
        let mut due = states.into_iter().filter(|(_, link, state)| {
            link.waiting.is_none() && self.config.refresh.next_request(state) <= now
        });
        let owner = due.next()?.0.clone();
        drop(due);

        let mut listed = Vec::new();
        for (tenant, resources) in &mut self.entries {
            for (resource, entry) in resources {
                if entry.owner.as_ref() != Some(&owner) {
                    continue;
                }
                entry.expire(now, &self.config.fallback);
                entry.asked = Some(entry.wants);
                listed.push(ResourceRequest {
                    tenant: tenant.clone(),
                    resource: resource.clone(),
                    wants: entry.wants,
                    has: entry.lease.map(|lease| lease.capacity),
                    clients: NonZeroU64::MIN,
                });
            }
        }
        let seq = self.next_seq;
        self.next_seq = seq.wrapping_add(1);
        let link = self.links.get_mut(&owner)?;
        link.last_request = Some(now);
        link.waiting = Some(Waiting {
            seq,
            sent: now,
            deadline: now.saturating_add(self.config.request_timeout),
        });
        let request = Request {
            client: self.id.clone(),
            seq,
            resources: listed,
        };
        Some((owner, request))
    }

    pub(super) fn next_poll(&self, now: I) -> Option<I> {
        let states = self.refresh_states(self.latest(now)).into_iter();
        let times = states.map(|(_, link, mut state)| {
            if let Some(waiting) = link.waiting {
                state.now = state.now.max(waiting.deadline);
                state.failures = state.failures.saturating_add(1);
                state.last_failure = Some(waiting.deadline);
            }
            self.config.refresh.next_request(&state).max(state.now)
        });
        times.min()
    }

    /// The owner whose response this is, or `None` if it does not count. Each grant
    /// that does goes to `applied`, with the end of its lease on this client's clock.
    pub(super) fn on_response(
        &mut self,
        now: I,
        response: &Response<T, R, Q, I::Duration>,
        mut applied: impl FnMut(&Grant<T, R, Q, I::Duration>, I),
    ) -> Option<A> {
        let now = self.advance(now);
        self.fail_on_timeout(now);
        let mut links = self.links.iter_mut();
        let (owner, link) = links.find(|(_, link)| link.is_waiting_for(response.seq))?;
        let waiting = link.waiting.take()?;
        link.last_response = Some(now);
        link.failures = 0;
        link.last_failure = None;

        let mut intervals = Vec::new();
        // The grants whose lease was over when they arrived.
        let mut over = BTreeSet::new();
        for grant in &response.grants {
            let entry = find(&mut self.entries, &grant.tenant, &grant.resource)
                // One that was added after the request, perhaps again after a
                // release that freed this very grant. Or one that has moved:
                // another allocator owns it, or this one owns it again.
                .filter(|entry| entry.asked.is_some() && entry.owner.as_ref() == Some(owner));
            let Some(entry) = entry else { continue };
            let fallback = &self.config.fallback;
            // The old lease ends at its own expiry, not at `now`.
            entry.expire(now, fallback);
            let usable = self.config.usable(grant.lease_length);
            let lease = Lease {
                capacity: grant.capacity,
                expiry: waiting.sent.saturating_add(usable),
                refresh_interval: grant.refresh_interval,
            };
            entry.apply(now, lease, grant.safe_capacity, fallback);
            applied(grant, lease.expiry);
            if !lease.is_valid(now) {
                over.insert((&grant.tenant, &grant.resource));
                intervals.push(grant.refresh_interval);
            }
        }
        let mut lacks_grant = false;
        for (tenant, resources) in &self.entries {
            for (resource, entry) in resources {
                if entry.owner.as_ref() != Some(owner) {
                    continue;
                }
                match entry.lease.filter(|lease| lease.is_valid(now)) {
                    Some(lease) => intervals.push(lease.refresh_interval),
                    // What was added after the request is due at once anyway.
                    None => {
                        lacks_grant |= entry.asked.is_some() && !over.contains(&(tenant, resource));
                    }
                }
            }
        }
        // Without a grant the interval is zero in Doorman (client.go:380-395).
        link.refresh_interval = intervals.into_iter().min().filter(|_| !lacks_grant);
        Some(owner.clone())
    }

    pub(super) fn on_send_failed(&mut self, now: I, seq: u64) {
        let now = self.advance(now);
        self.fail_on_timeout(now);
        let mut links = self.links.values_mut();
        if let Some(link) = links.find(|link| link.is_waiting_for(seq)) {
            link.fail(now);
        }
    }

    pub(super) fn try_acquire(
        &mut self,
        now: I,
        tenant: &T,
        resource: &R,
        n: Q,
    ) -> Result<(), Refusal> {
        let now = self.advance(now);
        let entry = find(&mut self.entries, tenant, resource).ok_or(Refusal::NotInUse)?;
        entry.expire(now, &self.config.fallback);
        entry.acquire(now, n)
    }

    pub(super) fn next_available(&mut self, now: I, tenant: &T, resource: &R, n: Q) -> Option<I> {
        let latest = self.advance(now);
        let at = self.earliest(latest, tenant, &[(resource, Some(n))])?;
        Some(if at == latest { now } else { at })
    }

    pub(super) fn next_available_all(&mut self, now: I, tenant: &T, needs: &[(R, Q)]) -> Option<I> {
        let latest = self.advance(now);
        let at = self.earliest(latest, tenant, &total(needs))?;
        Some(if at == latest { now } else { at })
    }

    pub(super) fn limit(&mut self, now: I, tenant: &T, resource: &R) -> Option<Limit<Q>> {
        let now = self.advance(now);
        let entry = find(&mut self.entries, tenant, resource)?;
        entry.expire(now, &self.config.fallback);
        Some(entry.limit)
    }

    pub(super) fn lease(&self, now: I, tenant: &T, resource: &R) -> Option<Lease<Q, I>> {
        let now = self.latest(now);
        let entry = self.entries.get(tenant)?.get(resource)?;
        entry.lease.filter(|lease| lease.is_valid(now))
    }

    /// Takes all of `needs` if the quotas have room and then `last` agrees.
    /// `last` is asked only when the quotas have room.
    pub(super) fn acquire_if(
        &mut self,
        now: I,
        tenant: &T,
        needs: &[(R, Q)],
        last: impl FnOnce() -> bool,
    ) -> Result<(), Refusal> {
        let now = self.advance(now);
        let amounts = total(needs);
        let refusals = amounts.iter().filter_map(|&(resource, n)| {
            let Some(entry) = find(&mut self.entries, tenant, resource) else {
                return Some(Refusal::NotInUse);
            };
            entry.expire(now, &self.config.fallback);
            entry.refusal(now, n)
        });
        if let Some(first) = refusals.min() {
            return Err(first);
        }
        if !last() {
            return Err(Refusal::MachineBusy);
        }
        // None of these refuses: all have just said that they have room.
        for (resource, n) in amounts {
            if let (Some(entry), Some(n)) = (find(&mut self.entries, tenant, resource), n) {
                entry.acquire(now, n)?;
            }
        }
        Ok(())
    }

    /// When all of `amounts` are available, each resource listed once. `now` is
    /// the latest time seen.
    fn earliest(&mut self, now: I, tenant: &T, amounts: &[(&R, Option<Q>)]) -> Option<I> {
        let mut all = now;
        for &(resource, n) in amounts {
            let entry = find(&mut self.entries, tenant, resource)?;
            entry.expire(now, &self.config.fallback);
            all = all.max(entry.limiter.next_available(now, n?)?);
        }
        Some(all)
    }

    /// The latest time seen, `now` included (OQ-S12).
    fn latest(&self, now: I) -> I {
        self.last.map_or(now, |last| last.max(now))
    }

    fn advance(&mut self, now: I) -> I {
        let now = self.latest(now);
        self.last = Some(now);
        now
    }

    fn fail_on_timeout(&mut self, now: I) {
        for link in self.links.values_mut() {
            link.fail_on_timeout(now);
        }
    }

    /// What each allocator that owns an entry is due, in order.
    fn refresh_states(&self, now: I) -> Vec<(&A, &Link<I>, RefreshState<I>)> {
        let mut states = BTreeMap::new();
        for entry in self.entries.values().flat_map(BTreeMap::values) {
            let link = entry.owner.as_ref();
            let Some((owner, link)) = link.and_then(|owner| self.links.get_key_value(owner)) else {
                continue;
            };
            let (_, state) = states
                .entry(owner)
                .or_insert_with(|| (link, link.refresh_state(now)));
            match entry.asked {
                Some(asked) => {
                    let change = DemandChange::between(asked, entry.wants);
                    state.demand_change = state.demand_change.max(change);
                }
                None => state.resource_added = true,
            }
        }
        let states = states.into_iter();
        states
            .map(|(owner, (link, state))| (owner, link, state))
            .collect()
    }
}

/// The sum of the amounts of each resource. `None` for a sum that the quantity
/// cannot express.
fn total<R: Ord, Q: Quantity>(needs: &[(R, Q)]) -> Vec<(&R, Option<Q>)> {
    let mut sums = BTreeMap::new();
    for (resource, n) in needs {
        *sums.entry(resource).or_insert(0) += u128::from(n.to_units());
    }
    let amount = |(resource, units)| {
        let n = Q::from_units_saturating(units);
        (resource, (u128::from(n.to_units()) == units).then_some(n))
    };
    sums.into_iter().map(amount).collect()
}

/// The entry of a (tenant, resource). It borrows the map only, and clones no
/// identifier.
fn find<'a, T: Ord, R: Ord, E>(
    entries: &'a mut Entries<T, R, E>,
    tenant: &T,
    resource: &R,
) -> Option<&'a mut E> {
    entries.get_mut(tenant)?.get_mut(resource)
}
