//! How a node behaves towards its parent.

use crate::client::ClientConfig;
use crate::{DoormanRefresh, Duration, Limit, LocalLimiter, Pessimistic, Quantity, Timestamp};

/// How a [`Node`](crate::Node) asks its parent.
///
/// It is a [`ClientConfig`] without what a node has no use for: a node does no work,
/// so it has no limiter, and without a lease it gives no grant, so it has no fallback.
/// The type parameters are the length of time (`D`) and the refresh policy (`P`).
///
/// The [`default`](Self::default) is that of a client: Doorman's refresh timing, a
/// clock drift of 5 % and a request timeout of 5 s.
///
/// Source: Doorman client.go:103-126 (`Option`) and design.md:418 (a server is a
/// client of the one above); `docs/design/tree.md`, "When a node asks".
#[derive(Clone, Debug)]
pub struct NodeConfig<D, P>(pub(super) ClientConfig<D, Pessimistic, P, NoWork>);

/// Source: `docs/design/lease-protocol.md`, "When the client asks".
impl<D: Duration> Default for NodeConfig<D, DoormanRefresh<D>> {
    fn default() -> Self {
        Self(ClientConfig::with_default_timing(Pessimistic, NoWork))
    }
}

impl<D: Duration, P> NodeConfig<D, P> {
    /// Sets when the node asks again. It is the policy of a client.
    ///
    /// Source: Doorman client.go:380-395; design.md:623.
    #[must_use]
    pub fn with_refresh<P2>(self, refresh: P2) -> NodeConfig<D, P2> {
        NodeConfig(self.0.with_refresh(refresh))
    }

    /// As [`ClientConfig::with_request_timeout`].
    ///
    /// Source: `docs/design/deviations.md`, D11.
    #[must_use]
    pub fn with_request_timeout(self, request_timeout: D) -> Self {
        Self(self.0.with_request_timeout(request_timeout))
    }

    /// As [`ClientConfig::with_max_clock_drift`], for the clocks of the node and of
    /// its parent. Use one value in the whole tree.
    ///
    /// Source: `docs/design/deviations.md`, D3.
    #[must_use]
    pub fn with_max_clock_drift(self, parts_per_million: u32) -> Self {
        Self(self.0.with_max_clock_drift(parts_per_million))
    }

    /// As [`ClientConfig::with_first_seq`]. A process that takes over a node keeps
    /// its identifier, so it needs a first `seq` above all those used before.
    ///
    /// Source: `docs/design/tree.md`, "Restarts";
    /// `docs/design/open-questions.md`, OQ-S26.
    #[must_use]
    pub fn with_first_seq(self, first_seq: u64) -> Self {
        Self(self.0.with_first_seq(first_seq))
    }
}

/// The limiter of a client that does no work itself.
#[derive(Clone, Copy, Debug)]
pub(super) struct NoWork;

impl<Q: Quantity, I: Timestamp> LocalLimiter<Q, I> for NoWork {
    fn set_limit(&mut self, _now: I, _limit: Limit<Q>) {}

    fn try_acquire(&mut self, _now: I, _n: Q) -> bool {
        false
    }

    fn next_available(&self, _now: I, _n: Q) -> Option<I> {
        None
    }
}
