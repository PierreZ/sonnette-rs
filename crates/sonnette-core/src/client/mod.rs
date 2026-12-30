//! The state machine on the client's side.

mod config;
mod entry;

pub use config::ClientConfig;

use crate::{
    DemandChange, DoormanRefresh, FallbackPolicy, Id, Limit, LocalLimiter, Machine, Quantity,
    RefreshPolicy, RefreshState, Refusal, Release, Request, ResourceRequest, Response,
    SafeCapacity, Timestamp, TokenBucket, Weights,
};
use core::num::NonZeroU64;
use entry::Entry;
use std::collections::BTreeMap;

/// Asks an allocator for capacity, and admits work within what it got.
///
/// It does nothing by itself. The program sends the [`Request`] that
/// [`poll`](Self::poll) returns, passes each response to
/// [`on_response`](Self::on_response), and calls
/// [`try_acquire`](Self::try_acquire) before each piece of work, which never
/// waits for the allocator. [`try_acquire_on`](Self::try_acquire_on) also asks
/// the [`Machine`] that does the work. Every method takes the time on the program's
/// clock. When a `now` is earlier than one seen before, the latest one counts
/// (`docs/design/open-questions.md`, OQ-S12); a method that takes `&self`
/// does not record its `now`.
///
/// A lease counts from the moment of the request, and the client drops it
/// earlier than the allocator does, by the largest clock drift
/// (`docs/design/invariants.md`, I2). Without a lease, the
/// [`FallbackPolicy`] gives the limit (I4).
///
/// The type parameters are the identifiers of clients (`C`), tenants (`T`)
/// and resources (`R`), the quantity (`Q`), the time (`I`), the fallback
/// policy (`F`), the refresh policy (`P`) and the local limiter (`L`).
///
/// Source: Doorman client.go:128-550 and design.md:256-291, 332-412;
/// `docs/design/lease-protocol.md`; `docs/design/deviations.md`, D1, D3, D4
/// and D11.
#[derive(Debug)]
pub struct Client<
    C,
    T,
    R,
    Q,
    I,
    F = SafeCapacity,
    P = DoormanRefresh<<I as Timestamp>::Duration>,
    L = TokenBucket<Q, I>,
> where
    I: Timestamp,
{
    id: C,
    config: ClientConfig<I::Duration, F, P, L>,
    /// The latest time seen.
    last: Option<I>,
    /// No tenant without a resource.
    entries: BTreeMap<T, BTreeMap<R, Entry<Q, I, L>>>,
    next_seq: u64,
    /// The request that waits for its answer.
    waiting: Option<Waiting<I>>,
    last_request: Option<I>,
    last_response: Option<I>,
    /// The smallest one of the grants held after the last response.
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

/// What a client holds of one (tenant, resource).
///
/// Source: Doorman doorman.proto:20-26 (`Lease`). The expiry is on the
/// client's own clock (`docs/design/deviations.md`, D2 and D3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Lease<Q, I: Timestamp> {
    /// What the client may use, in units per second.
    pub capacity: Q,
    /// The last instant at which the client uses the lease.
    pub expiry: I,
    /// How long the allocator asked the client to wait before the next
    /// request.
    pub refresh_interval: I::Duration,
}

impl<Q, I: Timestamp> Lease<Q, I> {
    /// A lease is valid at its expiry, as on the allocator's side (Doorman
    /// store.go:174).
    fn is_valid(&self, now: I) -> bool {
        now <= self.expiry
    }
}

impl<C, T, R, Q, I, F, P, L> Client<C, T, R, Q, I, F, P, L>
where
    C: Id,
    T: Id,
    R: Id,
    Q: Quantity,
    I: Timestamp,
    F: FallbackPolicy<Q>,
    P: RefreshPolicy<I>,
    L: LocalLimiter<Q, I> + Clone,
{
    /// A client that uses nothing yet. `id` must be unique among the live
    /// clients of the allocator. A client that restarts under the same `id`
    /// needs [`ClientConfig::with_first_seq`].
    ///
    /// Source: Doorman client.go:176-201 (`NewWithID`); design.md:238.
    #[must_use]
    pub fn new(id: C, config: ClientConfig<I::Duration, F, P, L>) -> Self {
        Self {
            id,
            last: None,
            entries: BTreeMap::new(),
            next_seq: config.first_seq,
            waiting: None,
            last_request: None,
            last_response: None,
            refresh_interval: None,
            failures: 0,
            last_failure: None,
            config,
        }
    }

    /// Starts to use a resource for a tenant, with a demand of `wants` per
    /// second. The client asks for capacity at the next [`poll`](Self::poll);
    /// until the grant arrives, the fallback policy applies.
    ///
    /// Returns false, and changes nothing, when the client uses it already:
    /// call [`set_wants`](Self::set_wants) then.
    ///
    /// Source: Doorman client.go:231-237 and 280-286 (`addResource`).
    pub fn add(&mut self, now: I, tenant: T, resource: R, wants: Q) -> bool {
        let now = self.advance(now);
        let resources = self.entries.entry(tenant).or_default();
        if resources.contains_key(&resource) {
            return false;
        }
        let limiter = self.config.limiter.clone();
        let entry = Entry::new(now, wants, limiter, &self.config.fallback);
        resources.insert(resource, entry);
        true
    }

    /// Changes the demand, in units per second. Zero is allowed. The next
    /// request carries it; a large change can bring that request forward. It
    /// has no effect on something that the client does not use.
    ///
    /// Source: Doorman client.go:527-537 (`Ask`); design.md:386-388.
    pub fn set_wants(&mut self, now: I, tenant: &T, resource: &R, wants: Q) {
        let now = self.advance(now);
        if let Some(entry) = find(&mut self.entries, tenant, resource) {
            entry.set_wants(now, wants, &self.config.fallback);
        }
    }

    /// Stops using a resource for a tenant. Returns the release to send, or
    /// `None` when the client did not use it.
    ///
    /// A release that is lost is harmless. One that arrives late is not, if
    /// the client has added the same thing again in the meantime: the
    /// allocator would then forget the new lease. To pause, call
    /// [`set_wants`](Self::set_wants) with zero instead.
    ///
    /// Source: Doorman client.go:288-304 (`removeResource`);
    /// design.md:397-412; `docs/design/open-questions.md`, OQ-S27.
    pub fn remove(&mut self, now: I, tenant: &T, resource: &R) -> Option<Release<C, T, R>> {
        self.advance(now);
        let resources = self.entries.get_mut(tenant)?;
        let (resource, _) = resources.remove_entry(resource)?;
        if resources.is_empty() {
            self.entries.remove(tenant);
        }
        Some(Release {
            client: self.id.clone(),
            resources: vec![(tenant.clone(), resource)],
        })
    }

    /// The request to send now, if one is due.
    ///
    /// There is none while an earlier request waits for its answer, nor when
    /// the client uses nothing. A request that has waited for the whole
    /// request timeout has failed. The leases count from `now`, so send the
    /// request without delay, or tell [`on_send_failed`](Self::on_send_failed).
    ///
    /// Source: Doorman client.go:216-278 and 313-326;
    /// `docs/design/lease-protocol.md`, "When the client asks".
    pub fn poll(&mut self, now: I) -> Option<Request<C, T, R, Q>> {
        let now = self.advance(now);
        self.fail_on_timeout(now);
        if self.waiting.is_some()
            || self.entries.is_empty()
            || self.config.refresh.next_request(&self.refresh_state(now)) > now
        {
            return None;
        }
        let mut listed = Vec::new();
        for (tenant, resources) in &mut self.entries {
            for (resource, entry) in resources {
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
        self.last_request = Some(now);
        self.waiting = Some(Waiting {
            seq,
            sent: now,
            deadline: now.saturating_add(self.config.request_timeout),
        });
        Some(Request {
            client: self.id.clone(),
            seq,
            resources: listed,
        })
    }

    /// When [`poll`](Self::poll) will next return a request if nothing else
    /// happens, so that the program can set a timer. It is `now` when a
    /// request is due, and `None` when the client uses nothing.
    ///
    /// While a request waits for its answer, this is the time of the retry
    /// after its timeout. Ask again after each call that changes the client.
    ///
    /// Source: Doorman client.go:266-276 (the timer of `run`).
    #[must_use]
    pub fn next_poll(&self, now: I) -> Option<I> {
        if self.entries.is_empty() {
            return None;
        }
        let mut state = self.refresh_state(self.latest(now));
        if let Some(waiting) = self.waiting {
            state.now = state.now.max(waiting.deadline);
            state.failures = state.failures.saturating_add(1);
            state.last_failure = Some(waiting.deadline);
        }
        Some(self.config.refresh.next_request(&state).max(state.now))
    }

    /// Applies the answer of the allocator.
    ///
    /// It counts only if it answers the request that waits: a response that is
    /// old, doubled, or later than the request timeout changes nothing. What
    /// the request listed and the response does not grant keeps its old lease
    /// until that expires. A grant for anything else is ignored.
    ///
    /// Source: Doorman client.go:351-395; design.md:382;
    /// `docs/design/deviations.md`, D3 and D4.
    pub fn on_response(&mut self, now: I, response: &Response<T, R, Q, I::Duration>) {
        let now = self.advance(now);
        self.fail_on_timeout(now);
        let Some(waiting) = self.waiting.take_if(|it| it.seq == response.seq) else {
            return;
        };
        self.last_response = Some(now);
        self.failures = 0;
        self.last_failure = None;

        let mut intervals = Vec::new();
        for grant in &response.grants {
            let entry = find(&mut self.entries, &grant.tenant, &grant.resource)
                // One that was added after the request, perhaps again after a
                // release that freed this very grant.
                .filter(|entry| entry.asked.is_some());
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
            intervals.push(grant.refresh_interval);
        }
        let held = self.entries.values().flat_map(BTreeMap::values);
        let held = held.filter_map(|entry| entry.lease.filter(|lease| lease.is_valid(now)));
        intervals.extend(held.map(|lease| lease.refresh_interval));
        self.refresh_interval = intervals.into_iter().min();
    }

    /// Tells the client that the request `seq` could not be sent, or that the
    /// transport gave up on it. It counts as failed at once and not only after
    /// the request timeout. Ignored unless that request waits for its answer.
    ///
    /// Source: Doorman client.go:334-349; `docs/design/deviations.md`, D11.
    pub fn on_send_failed(&mut self, now: I, seq: u64) {
        let now = self.advance(now);
        self.fail_on_timeout(now);
        if self.waiting.is_some_and(|waiting| waiting.seq == seq) {
            self.fail(now);
        }
    }

    /// Admits `n` units of work, or admits none and says why. It never waits.
    ///
    /// Source: `DynamoDB` ATC'22 §4.2; `docs/design/deviations.md`, D10;
    /// `docs/design/machine-limit.md`, "The answer to an acquire";
    /// `docs/design/invariants.md`, I2, I4 and I5.
    ///
    /// # Errors
    ///
    /// The [`Refusal`], which is never [`Refusal::MachineBusy`].
    pub fn try_acquire(&mut self, now: I, tenant: &T, resource: &R, n: Q) -> Result<(), Refusal> {
        let now = self.advance(now);
        let entry = find(&mut self.entries, tenant, resource).ok_or(Refusal::NotInUse)?;
        entry.expire(now, &self.config.fallback);
        entry.acquire(now, n)
    }

    /// As [`try_acquire`](Self::try_acquire), for work that needs several
    /// resources: it takes from all of them or from none. The amounts of a
    /// resource that is listed twice add up; a sum that the quantity cannot
    /// express is refused.
    ///
    /// Source: `docs/design/dimensions.md`; `docs/design/deviations.md`, D10;
    /// `docs/design/machine-limit.md`, "The answer to an acquire".
    ///
    /// # Errors
    ///
    /// The first [`Refusal`], in the order of its variants, over all of
    /// `needs`. It is never [`Refusal::MachineBusy`].
    pub fn try_acquire_all(&mut self, now: I, tenant: &T, needs: &[(R, Q)]) -> Result<(), Refusal> {
        self.acquire_if(now, tenant, needs, || true)
    }

    /// As [`try_acquire_all`](Self::try_acquire_all), for work that this
    /// `machine` does: it takes from the quotas and from the machine, or from
    /// none of them. `cost` is what the work costs the machine, in the unit of
    /// [`Machine::try_acquire`].
    ///
    /// The machine is asked last. It counts the work that it refuses, for its
    /// [`report`](Machine::report), and does not see what a quota refuses.
    ///
    /// Work that this machine refuses as busy does not belong in the
    /// [`wants`](Self::set_wants) of this client, but in those of the machine
    /// that takes it.
    ///
    /// Source: `DynamoDB` ATC'22 §4.1.1 (a request passes the bucket of the
    /// partition and that of the node); `docs/design/machine-limit.md`, "The
    /// answer to an acquire" and "The leases of a full machine";
    /// `docs/design/invariants.md`, I10 and I11.
    ///
    /// # Errors
    ///
    /// The first [`Refusal`], in the order of its variants.
    pub fn try_acquire_on<W: Weights<T>>(
        &mut self,
        now: I,
        machine: &mut Machine<T, Q, I, W>,
        cost: Q,
        tenant: &T,
        needs: &[(R, Q)],
    ) -> Result<(), Refusal> {
        self.acquire_if(now, tenant, needs, || {
            machine.try_acquire(now, tenant, cost)
        })
    }

    /// The earliest time at which [`try_acquire`](Self::try_acquire) admits
    /// `n` units, for a program that waits or that answers "retry later". It
    /// is `now` exactly when it would admit them now, and it takes nothing.
    ///
    /// `None` when the client does not use the resource, or when the limit in
    /// force never admits `n`: a rate of zero, or more than the limiter holds.
    /// A later response can change that.
    ///
    /// The answer holds while the limit in force stays the same and nothing
    /// else is admitted. It is not a reservation, so call `try_acquire` at
    /// that time. In particular, it does not look past the
    /// [expiry](Lease::expiry) of the lease: when the lease ends before that
    /// time, the fallback limit applies from then on, and the work may be
    /// admitted earlier, later or never.
    ///
    /// Source: Doorman ratelimiter.go:214-228 (`Wait`);
    /// `docs/design/deviations.md`, D10; `docs/design/open-questions.md`,
    /// OQ-S28.
    pub fn next_available(&mut self, now: I, tenant: &T, resource: &R, n: Q) -> Option<I> {
        let latest = self.advance(now);
        let at = self.earliest(latest, tenant, &[(resource, Some(n))])?;
        Some(if at == latest { now } else { at })
    }

    /// As [`next_available`](Self::next_available), for
    /// [`try_acquire_all`](Self::try_acquire_all): the earliest time at which
    /// all of `needs` are admitted together. `None` when one of them never is.
    ///
    /// Source: `docs/design/dimensions.md`; `docs/design/deviations.md`, D10;
    /// `docs/design/open-questions.md`, OQ-S28.
    pub fn next_available_all(&mut self, now: I, tenant: &T, needs: &[(R, Q)]) -> Option<I> {
        let latest = self.advance(now);
        let at = self.earliest(latest, tenant, &total(needs))?;
        Some(if at == latest { now } else { at })
    }

    /// As [`next_available_all`](Self::next_available_all), for
    /// [`try_acquire_on`](Self::try_acquire_on): the earliest time at which the
    /// quotas and the machine admit the work together. `None` when one of them
    /// never does. It takes nothing, and the machine counts nothing.
    ///
    /// The next [`Machine::set_usage`] can change the answer, as a response
    /// can.
    ///
    /// Source: `docs/design/machine-limit.md`, "The answer to an acquire";
    /// `docs/design/open-questions.md`, OQ-S28.
    pub fn next_available_on<W: Weights<T>>(
        &mut self,
        now: I,
        machine: &Machine<T, Q, I, W>,
        cost: Q,
        tenant: &T,
        needs: &[(R, Q)],
    ) -> Option<I> {
        let quotas = self.next_available_all(now, tenant, needs)?;
        Some(quotas.max(machine.next_available(now, tenant, cost)?))
    }

    /// The limit in force: the capacity of the lease or, without one, the
    /// limit of the fallback policy. `None` when the client does not use it.
    ///
    /// Source: Doorman client.go:128-131 (`Capacity`); design.md:281-291.
    pub fn limit(&mut self, now: I, tenant: &T, resource: &R) -> Option<Limit<Q>> {
        let now = self.advance(now);
        let entry = find(&mut self.entries, tenant, resource)?;
        entry.expire(now, &self.config.fallback);
        Some(entry.limit)
    }

    /// The lease that the client holds, or `None` when it has none or when it
    /// has expired. Unlike [`limit`](Self::limit), it tells a lease from the
    /// fallback.
    ///
    /// Source: Doorman design.md:262-268 (`has`).
    #[must_use]
    pub fn lease(&self, now: I, tenant: &T, resource: &R) -> Option<Lease<Q, I>> {
        let now = self.latest(now);
        let entry = self.entries.get(tenant)?.get(resource)?;
        entry.lease.filter(|lease| lease.is_valid(now))
    }

    /// Takes all of `needs` if the quotas have room and then `last` agrees.
    /// `last` is asked only when the quotas have room.
    fn acquire_if(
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

    fn refresh_state(&self, now: I) -> RefreshState<I> {
        let entries = || self.entries.values().flat_map(BTreeMap::values);
        RefreshState {
            now,
            last_request: self.last_request,
            last_response: self.last_response,
            refresh_interval: self.refresh_interval,
            failures: self.failures,
            last_failure: self.last_failure,
            resource_added: entries().any(|entry| entry.asked.is_none()),
            demand_change: entries()
                .filter_map(|entry| Some(DemandChange::between(entry.asked?, entry.wants)))
                .max()
                .unwrap_or(DemandChange::NONE),
        }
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
    entries: &'a mut BTreeMap<T, BTreeMap<R, E>>,
    tenant: &T,
    resource: &R,
) -> Option<&'a mut E> {
    entries.get_mut(tenant)?.get_mut(resource)
}

#[cfg(test)]
mod tests;
