//! How a client behaves.

use crate::{DoormanRefresh, Duration, Quantity, SafeCapacity, Timestamp, TokenBucket};

/// Parts per million in one.
const ONE: u32 = 1_000_000;

/// The policies and the parameters of a [`Client`](crate::Client).
///
/// The type parameters are the length of time (`D`), the fallback policy
/// (`F`), the refresh policy (`P`) and the local limiter (`L`). They follow
/// from the values, so a program rarely writes them.
///
/// The [`default`](Self::default) is the safe capacity mode, Doorman's refresh
/// timing, a token bucket of one second, a clock drift of 5 % and a request
/// timeout of 5 s.
///
/// Source: Doorman client.go:103-126 (`Option`);
/// `docs/design/lease-protocol.md`; `docs/design/open-questions.md`, OQ-S3 and
/// OQ-S13.
#[derive(Clone, Debug)]
pub struct ClientConfig<D, F, P, L> {
    pub(super) fallback: F,
    pub(super) refresh: P,
    pub(super) limiter: L,
    pub(super) request_timeout: D,
    max_clock_drift: u32,
    pub(super) first_seq: u64,
}

/// Source: `docs/design/lease-protocol.md`, "When a lease expires" (safe
/// capacity is the default choice).
impl<Q: Quantity, I: Timestamp> Default
    for ClientConfig<I::Duration, SafeCapacity, DoormanRefresh<I::Duration>, TokenBucket<Q, I>>
{
    fn default() -> Self {
        Self::with_default_timing(SafeCapacity, TokenBucket::default())
    }
}

impl<D: Duration, F, L> ClientConfig<D, F, DoormanRefresh<D>, L> {
    /// The defaults that do not depend on what the client does with a lease.
    pub(super) fn with_default_timing(fallback: F, limiter: L) -> Self {
        Self {
            fallback,
            refresh: DoormanRefresh::default(),
            limiter,
            request_timeout: D::from_nanos(5_000_000_000),
            max_clock_drift: 50_000,
            first_seq: 0,
        }
    }
}

impl<D: Duration, F, P, L> ClientConfig<D, F, P, L> {
    /// Sets what the client does while it holds no lease.
    ///
    /// Source: Doorman design.md:283-291.
    #[must_use]
    pub fn with_fallback<F2>(self, fallback: F2) -> ClientConfig<D, F2, P, L> {
        ClientConfig {
            fallback,
            refresh: self.refresh,
            limiter: self.limiter,
            request_timeout: self.request_timeout,
            max_clock_drift: self.max_clock_drift,
            first_seq: self.first_seq,
        }
    }

    /// Sets when the client asks again.
    ///
    /// Source: Doorman client.go:380-395; design.md:384-391.
    #[must_use]
    pub fn with_refresh<P2>(self, refresh: P2) -> ClientConfig<D, F, P2, L> {
        ClientConfig {
            fallback: self.fallback,
            refresh,
            limiter: self.limiter,
            request_timeout: self.request_timeout,
            max_clock_drift: self.max_clock_drift,
            first_seq: self.first_seq,
        }
    }

    /// Sets how the client enforces a limit. Each (tenant, resource) gets a
    /// clone of `limiter`, which must have seen no call.
    ///
    /// Source: `DynamoDB` ATC'22 §4.2; `docs/design/lease-protocol.md`, "How
    /// the client enforces a grant".
    #[must_use]
    pub fn with_limiter<L2>(self, limiter: L2) -> ClientConfig<D, F, P, L2> {
        ClientConfig {
            fallback: self.fallback,
            refresh: self.refresh,
            limiter,
            request_timeout: self.request_timeout,
            max_clock_drift: self.max_clock_drift,
            first_seq: self.first_seq,
        }
    }

    /// Sets how long the client waits for a response before the request counts
    /// as failed.
    ///
    /// Source: `docs/design/deviations.md`, D11;
    /// `docs/design/open-questions.md`, OQ-S13.
    #[must_use]
    pub fn with_request_timeout(self, request_timeout: D) -> Self {
        Self {
            request_timeout,
            ..self
        }
    }

    /// Sets the bound on the rate error of any clock, the allocator's and the
    /// client's, in parts per million: 50 000 is 5 %. A larger one makes the
    /// client drop its leases earlier. From one million on, a clock may stand
    /// still, so a lease is only valid at the instant of its request.
    ///
    /// Source: `docs/design/deviations.md`, D3;
    /// `docs/design/open-questions.md`, OQ-S3.
    #[must_use]
    pub fn with_max_clock_drift(self, parts_per_million: u32) -> Self {
        Self {
            max_clock_drift: parts_per_million,
            ..self
        }
    }

    /// Sets the `seq` of the first request, zero by default.
    ///
    /// A client that restarts under the same identifier needs one above every
    /// `seq` that it used before. Otherwise a late response to its previous
    /// life can pass for the answer to a new request, and the client would use
    /// that lease for too long. The wall clock in nanoseconds will do. It is
    /// not needed with a new identifier for each start, as in Doorman
    /// (client.go:106-115), or when the transport drops such responses.
    ///
    /// Source: `docs/design/deviations.md`, D4;
    /// `docs/design/open-questions.md`, OQ-S26.
    #[must_use]
    pub fn with_first_seq(self, first_seq: u64) -> Self {
        Self { first_seq, ..self }
    }

    /// `L × (1 − ρ) / (1 + ρ)`, rounded down: how long the client uses a
    /// lease, counted from its request.
    ///
    /// Source: `docs/design/lease-protocol.md`, "Time".
    pub(super) fn usable(&self, lease_length: D) -> D {
        let slow = ONE.saturating_sub(self.max_clock_drift);
        let fast = u64::from(ONE) + u64::from(self.max_clock_drift);
        lease_length.mul_ratio(u64::from(slow), fast)
    }
}
