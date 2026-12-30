//! The client of several allocators.

use super::inner::Inner;
use super::{ClientConfig, Lease};
use crate::{
    DoormanRefresh, FallbackPolicy, Id, Limit, LocalLimiter, Machine, Quantity, RefreshPolicy,
    Refusal, Release, Request, Response, Ring, RingKey, SafeCapacity, Timestamp, TokenBucket,
    Weights,
};

/// A [`Client`](crate::Client) whose resources are on the allocators of a
/// [`Ring`].
///
/// It asks the owner of each resource, and admits work without a thought for
/// who that is. Each allocator that owns something it uses has a request, a
/// timer and a count of failures of its own, so a slow or dead one does not
/// delay the others.
///
/// ```
/// use sonnette_core::{ClientConfig, Nanos, Ring, RingClient};
/// use std::num::NonZeroU16;
///
/// let list = |names: &[&'static str]| -> Vec<_> {
///     names.iter().map(|name| (*name, NonZeroU16::MIN)).collect()
/// };
/// let now = Nanos(0);
/// let ring = Ring::new(1, list(&["a1", "a2", "a3"]));
/// let mut client: RingClient<&str, &str, &str, &str, u64, Nanos> =
///     RingClient::new("machine-1", ClientConfig::default(), ring);
/// for resource in ["orders", "users", "carts"] {
///     client.add(now, "shop", resource, 100);
/// }
/// // One request for each allocator, until there is none.
/// let mut asked = Vec::new();
/// while let Some((allocator, request)) = client.poll(now) {
///     asked.push((allocator, request.resources.len()));
/// }
/// assert_eq!(asked, [("a1", 1), ("a2", 2)]);
///
/// // A fourth allocator joins. It now owns `users` and `carts`.
/// assert!(client.set_ring(now, Ring::new(2, list(&["a1", "a2", "a3", "a4"]))));
/// let (allocator, request) = client.poll(now).expect("they are new for a4");
/// assert_eq!((allocator, request.resources.len()), ("a4", 2));
/// ```
///
/// The type parameters are the identifiers of allocators (`A`), and those of
/// [`Client`](crate::Client).
///
/// Source: `DynamoDB` ATC'22 §4.2 (a router with a bucket for each table, and a
/// ring of allocators); `docs/design/ring.md`, "The client";
/// `docs/design/deviations.md`, D32; `docs/design/open-questions.md`, OQ-S55
/// and OQ-S57.
#[derive(Debug)]
pub struct RingClient<
    A,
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
    ring: Ring<A>,
    inner: Inner<A, C, T, R, Q, I, F, P, L>,
}

impl<A, C, T, R, Q, I, F, P, L> RingClient<A, C, T, R, Q, I, F, P, L>
where
    A: Id + RingKey,
    C: Id,
    T: Id,
    R: Id + RingKey,
    Q: Quantity,
    I: Timestamp,
    F: FallbackPolicy<Q>,
    P: RefreshPolicy<I>,
    L: LocalLimiter<Q, I> + Clone,
{
    /// A client that uses nothing yet. `id` must be unique among the live
    /// clients of all the allocators. A client that restarts under the same
    /// `id` needs [`ClientConfig::with_first_seq`], one value for all
    /// allocators.
    ///
    /// Source: Doorman client.go:176-201 (`NewWithID`); `docs/design/ring.md`,
    /// "The client".
    #[must_use]
    pub fn new(id: C, config: ClientConfig<I::Duration, F, P, L>, ring: Ring<A>) -> Self {
        Self {
            ring,
            inner: Inner::new(id, config),
        }
    }

    /// Replaces the list of allocators. Returns false, and changes nothing,
    /// when its version is not above that of the current one.
    ///
    /// A resource that gets another owner keeps its lease, and work goes on. The
    /// client asks the new owner at the next [`poll`](Self::poll), or once the
    /// request that waits there is answered or has failed. An answer of the old
    /// owner does not count any more. **Tell the old owner nothing**: if it does
    /// not have the new list yet, it would give the capacity to somebody else
    /// while this client goes on using it.
    ///
    /// Without any allocator in the list, the client asks nobody and its leases
    /// run out.
    ///
    /// Source: `docs/design/ring.md`, "The list" and "The client";
    /// `docs/design/open-questions.md`, OQ-S53 and OQ-S55.
    pub fn set_ring(&mut self, now: I, ring: Ring<A>) -> bool {
        if ring.version() <= self.ring.version() {
            return false;
        }
        self.ring = ring;
        let owner_of = |resource: &R| self.ring.owner(resource).cloned();
        self.inner.set_owners(now, owner_of);
        true
    }

    /// The list that the client uses, for example to send its version along with
    /// a request.
    ///
    /// Source: `docs/design/ring.md`, "A request for something that the allocator
    /// does not own".
    #[must_use]
    pub fn ring(&self) -> &Ring<A> {
        &self.ring
    }

    /// As [`Client::add`](crate::Client::add). The client asks the owner of the
    /// resource.
    ///
    /// Source: Doorman client.go:231-237 and 280-286 (`addResource`).
    pub fn add(&mut self, now: I, tenant: T, resource: R, wants: Q) -> bool {
        let owner = self.ring.owner(&resource).cloned();
        self.inner.add(now, owner, tenant, resource, wants)
    }

    /// As [`Client::set_wants`](crate::Client::set_wants).
    ///
    /// Source: Doorman client.go:527-537 (`Ask`); design.md:386-388.
    pub fn set_wants(&mut self, now: I, tenant: &T, resource: &R, wants: Q) {
        self.inner.set_wants(now, tenant, resource, wants);
    }

    /// As [`Client::remove`](crate::Client::remove). The release goes to the
    /// allocator beside it, the owner by the current list. There is none when the
    /// list is empty.
    ///
    /// Source: Doorman client.go:288-304 (`removeResource`);
    /// `docs/design/ring.md`, "The client".
    pub fn remove(&mut self, now: I, tenant: &T, resource: &R) -> Option<(A, Release<C, T, R>)> {
        let (owner, release) = self.inner.remove(now, tenant, resource)?;
        Some((owner?, release))
    }

    /// A request to send now, and the allocator to send it to. **Call it until it
    /// returns `None`**, because several can be due.
    ///
    /// Each allocator has at most one request that waits for its answer. See
    /// [`Client::poll`](crate::Client::poll) for the rest.
    ///
    /// Source: Doorman client.go:216-278 and 313-326; `docs/design/ring.md`, "The
    /// client"; `docs/design/deviations.md`, D32.
    pub fn poll(&mut self, now: I) -> Option<(A, Request<C, T, R, Q>)> {
        self.inner.poll(now)
    }

    /// When [`poll`](Self::poll) will next return a request, for any allocator, if
    /// nothing else happens. `None` when there is nothing to ask for, or nobody to
    /// ask. See [`Client::next_poll`](crate::Client::next_poll).
    ///
    /// Source: Doorman client.go:266-276 (the timer of `run`);
    /// `docs/design/ring.md`, "The client".
    #[must_use]
    pub fn next_poll(&self, now: I) -> Option<I> {
        self.inner.next_poll(now)
    }

    /// Applies the answer of any of the allocators. Its `seq` tells which request
    /// it answers, as in [`Client::on_response`](crate::Client::on_response). What
    /// it grants for a resource that has moved since then does not count.
    ///
    /// Source: Doorman client.go:351-395; `docs/design/ring.md`, "The client";
    /// `docs/design/open-questions.md`, OQ-S57.
    pub fn on_response(&mut self, now: I, response: &Response<T, R, Q, I::Duration>) {
        self.inner.on_response(now, response, |_, _| {});
    }

    /// As [`Client::on_send_failed`](crate::Client::on_send_failed). Only the
    /// allocator of that request is asked later for it.
    ///
    /// Source: Doorman client.go:334-349; `docs/design/deviations.md`, D11 and
    /// D32.
    pub fn on_send_failed(&mut self, now: I, seq: u64) {
        self.inner.on_send_failed(now, seq);
    }

    /// As [`Client::try_acquire`](crate::Client::try_acquire).
    ///
    /// Source: `DynamoDB` ATC'22 §4.2; `docs/design/deviations.md`, D10.
    ///
    /// # Errors
    ///
    /// The [`Refusal`], which is never [`Refusal::MachineBusy`].
    pub fn try_acquire(&mut self, now: I, tenant: &T, resource: &R, n: Q) -> Result<(), Refusal> {
        self.inner.try_acquire(now, tenant, resource, n)
    }

    /// As [`Client::try_acquire_all`](crate::Client::try_acquire_all). The
    /// resources may have different owners.
    ///
    /// Source: `docs/design/dimensions.md`; `docs/design/ring.md`, "The client".
    ///
    /// # Errors
    ///
    /// The first [`Refusal`], in the order of its variants, over all of
    /// `needs`. It is never [`Refusal::MachineBusy`].
    pub fn try_acquire_all(&mut self, now: I, tenant: &T, needs: &[(R, Q)]) -> Result<(), Refusal> {
        self.inner.acquire_if(now, tenant, needs, || true)
    }

    /// As [`Client::try_acquire_on`](crate::Client::try_acquire_on). The
    /// resources may have different owners.
    ///
    /// Source: `docs/design/machine-limit.md`, "The answer to an acquire";
    /// `docs/design/ring.md`, "The client".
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
        self.inner.acquire_if(now, tenant, needs, || {
            machine.try_acquire(now, tenant, cost)
        })
    }

    /// As [`Client::next_available`](crate::Client::next_available).
    ///
    /// Source: Doorman ratelimiter.go:214-228 (`Wait`);
    /// `docs/design/open-questions.md`, OQ-S28.
    pub fn next_available(&mut self, now: I, tenant: &T, resource: &R, n: Q) -> Option<I> {
        self.inner.next_available(now, tenant, resource, n)
    }

    /// As [`Client::next_available_all`](crate::Client::next_available_all).
    ///
    /// Source: `docs/design/dimensions.md`; `docs/design/open-questions.md`,
    /// OQ-S28.
    pub fn next_available_all(&mut self, now: I, tenant: &T, needs: &[(R, Q)]) -> Option<I> {
        self.inner.next_available_all(now, tenant, needs)
    }

    /// As [`Client::next_available_on`](crate::Client::next_available_on).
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

    /// As [`Client::limit`](crate::Client::limit).
    ///
    /// Source: Doorman client.go:128-131 (`Capacity`); design.md:281-291.
    pub fn limit(&mut self, now: I, tenant: &T, resource: &R) -> Option<Limit<Q>> {
        self.inner.limit(now, tenant, resource)
    }

    /// As [`Client::lease`](crate::Client::lease), whichever allocator granted it.
    ///
    /// Source: Doorman design.md:262-268 (`has`); `docs/design/ring.md`, "The
    /// client".
    #[must_use]
    pub fn lease(&self, now: I, tenant: &T, resource: &R) -> Option<Lease<Q, I>> {
        self.inner.lease(now, tenant, resource)
    }
}
