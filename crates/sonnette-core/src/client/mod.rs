//! The state machine on the client's side.

mod config;
mod entry;
mod inner;
mod node;
mod ring;

pub use config::ClientConfig;
pub use node::{Node, NodeConfig, RingNode};
pub use ring::RingClient;

use crate::{
    DoormanRefresh, FallbackPolicy, Id, Limit, LocalLimiter, Machine, Quantity, RefreshPolicy,
    Refusal, Release, Request, Response, SafeCapacity, Timestamp, TokenBucket, Weights,
};
use inner::Inner;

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
/// For the allocators of a [`Ring`](crate::Ring), use a [`RingClient`].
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
    /// There is one allocator, and it has no name.
    inner: Inner<(), C, T, R, Q, I, F, P, L>,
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
            inner: Inner::new(id, config),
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
        self.inner.add(now, Some(()), tenant, resource, wants)
    }

    /// Changes the demand, in units per second. Zero is allowed. The next
    /// request carries it; a large change can bring that request forward. It
    /// has no effect on something that the client does not use.
    ///
    /// Source: Doorman client.go:527-537 (`Ask`); design.md:386-388.
    pub fn set_wants(&mut self, now: I, tenant: &T, resource: &R, wants: Q) {
        self.inner.set_wants(now, tenant, resource, wants);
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
        let (_, release) = self.inner.remove(now, tenant, resource)?;
        Some(release)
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
        let ((), request) = self.inner.poll(now)?;
        Some(request)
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
        self.inner.next_poll(now)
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
        self.inner.on_response(now, response, |_, _| {});
    }

    /// Tells the client that the request `seq` could not be sent, or that the
    /// transport gave up on it. It counts as failed at once and not only after
    /// the request timeout. Ignored unless that request waits for its answer.
    ///
    /// Source: Doorman client.go:334-349; `docs/design/deviations.md`, D11.
    pub fn on_send_failed(&mut self, now: I, seq: u64) {
        self.inner.on_send_failed(now, seq);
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
        self.inner.try_acquire(now, tenant, resource, n)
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
        self.inner.acquire_if(now, tenant, needs, || true)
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
        self.inner.acquire_if(now, tenant, needs, || {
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
        self.inner.next_available(now, tenant, resource, n)
    }

    /// As [`next_available`](Self::next_available), for
    /// [`try_acquire_all`](Self::try_acquire_all): the earliest time at which
    /// all of `needs` are admitted together. `None` when one of them never is.
    ///
    /// Source: `docs/design/dimensions.md`; `docs/design/deviations.md`, D10;
    /// `docs/design/open-questions.md`, OQ-S28.
    pub fn next_available_all(&mut self, now: I, tenant: &T, needs: &[(R, Q)]) -> Option<I> {
        self.inner.next_available_all(now, tenant, needs)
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
        self.inner.limit(now, tenant, resource)
    }

    /// The lease that the client holds, or `None` when it has none or when it
    /// has expired. Unlike [`limit`](Self::limit), it tells a lease from the
    /// fallback.
    ///
    /// Source: Doorman design.md:262-268 (`has`).
    #[must_use]
    pub fn lease(&self, now: I, tenant: &T, resource: &R) -> Option<Lease<Q, I>> {
        self.inner.lease(now, tenant, resource)
    }
}

#[cfg(test)]
mod tests;
