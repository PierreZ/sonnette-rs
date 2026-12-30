//! What a client keeps for one (tenant, resource).

use super::Lease;
use crate::{Expired, FallbackPolicy, Limit, LocalLimiter, Quantity, Refusal, Timestamp};

/// Source: Doorman design.md:262-268 (`ClientResourceState`); client.go:491-504
/// (`resourceImpl`).
#[derive(Debug)]
pub(super) struct Entry<A, Q, I: Timestamp, L> {
    /// The allocator to ask, or `None` if there is none.
    pub(super) owner: Option<A>,
    pub(super) wants: Q,
    /// The `wants` of the last request to the owner, or `None` if it did not
    /// list this entry.
    pub(super) asked: Option<Q>,
    /// Dropped by [`expire`](Self::expire), which every call that uses it runs
    /// first.
    pub(super) lease: Option<Lease<Q, I>>,
    /// The capacity of the last lease that expired.
    last_capacity: Option<Q>,
    /// Of the last response.
    safe_capacity: Option<Q>,
    /// The limit that `limiter` has.
    pub(super) limit: Limit<Q>,
    pub(super) limiter: L,
}

impl<A, Q: Quantity, I: Timestamp, L: LocalLimiter<Q, I>> Entry<A, Q, I, L> {
    /// An entry with no lease, so in the fallback state.
    pub(super) fn new(
        now: I,
        owner: Option<A>,
        wants: Q,
        limiter: L,
        fallback: &impl FallbackPolicy<Q>,
    ) -> Self {
        let mut entry = Self {
            owner,
            wants,
            asked: None,
            lease: None,
            last_capacity: None,
            safe_capacity: None,
            // What a limiter that has seen no call admits.
            limit: Limit::Rate(Q::ZERO),
            limiter,
        };
        entry.fall_back(now, fallback);
        entry
    }

    /// Drops the lease if it has expired. The fallback limit counts from the
    /// expiry and not from `now`, so it does not matter when the program calls.
    ///
    /// Source: Doorman design.md:281, 393-395; `docs/design/deviations.md`, D11.
    pub(super) fn expire(&mut self, now: I, fallback: &impl FallbackPolicy<Q>) {
        if let Some(lease) = self.lease.take_if(|lease| !lease.is_valid(now)) {
            self.last_capacity = Some(lease.capacity);
            self.fall_back(lease.expiry, fallback);
        }
    }

    /// Replaces the lease, even by one that has expired already: the allocator
    /// has forgotten the old one.
    ///
    /// Source: Doorman client.go:351-378; design.md:265-266.
    pub(super) fn apply(
        &mut self,
        now: I,
        lease: Lease<Q, I>,
        safe_capacity: Option<Q>,
        fallback: &impl FallbackPolicy<Q>,
    ) {
        self.safe_capacity = safe_capacity;
        if lease.is_valid(now) {
            self.set_limit(now, Limit::Rate(lease.capacity));
            self.lease = Some(lease);
        } else {
            self.lease = None;
            self.last_capacity = Some(lease.capacity);
            self.fall_back(now, fallback);
        }
    }

    /// Why the limit in force does not admit `n` now, or `None` when it does.
    /// It takes nothing. `n` is `None` for a sum that the quantity cannot
    /// express. The caller runs [`expire`](Self::expire) first.
    ///
    /// Source: `docs/design/machine-limit.md`, "The answer to an acquire".
    pub(super) fn refusal(&self, now: I, n: Option<Q>) -> Option<Refusal> {
        let Some(n) = n else {
            return Some(Refusal::TooLarge);
        };
        match self.limiter.next_available(now, n) {
            Some(at) if at <= now => None,
            None if self.limit != Limit::Rate(Q::ZERO) => Some(Refusal::TooLarge),
            _ => Some(Refusal::TenantOverQuota),
        }
    }

    /// Takes `n`, or takes nothing and says why. The caller runs
    /// [`expire`](Self::expire) first.
    pub(super) fn acquire(&mut self, now: I, n: Q) -> Result<(), Refusal> {
        if self.limiter.try_acquire(now, n) {
            return Ok(());
        }
        // A limiter that refuses what it said to have room for is broken.
        Err(self
            .refusal(now, Some(n))
            .unwrap_or(Refusal::TenantOverQuota))
    }

    /// Changes the demand. In the fallback state the limit can depend on it.
    ///
    /// Source: Doorman client.go:527-537 (`Ask`).
    pub(super) fn set_wants(&mut self, now: I, wants: Q, fallback: &impl FallbackPolicy<Q>) {
        self.expire(now, fallback);
        self.wants = wants;
        if self.lease.is_none() {
            self.fall_back(now, fallback);
        }
    }

    /// Source: Doorman design.md:283-291.
    fn fall_back(&mut self, at: I, fallback: &impl FallbackPolicy<Q>) {
        let limit = fallback.limit(&Expired {
            wants: self.wants,
            last_capacity: self.last_capacity,
            safe_capacity: self.safe_capacity,
        });
        self.set_limit(at, limit);
    }

    /// Only a limit that changed reaches the limiter, as in Doorman
    /// client.go:366-377.
    fn set_limit(&mut self, at: I, limit: Limit<Q>) {
        if self.limit != limit {
            self.limit = limit;
            self.limiter.set_limit(at, limit);
        }
    }
}
