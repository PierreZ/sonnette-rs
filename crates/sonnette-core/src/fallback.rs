//! What a client does while it holds no lease.

use crate::{Limit, Quantity};

/// What a client knows about one (tenant, resource) once its lease has
/// expired.
///
/// A client that never had a grant is in the same state, with neither
/// capacity (`docs/design/lease-protocol.md`, "When a lease expires").
///
/// Source: Doorman design.md:262-268 (`ClientResourceState`) and 393-395.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expired<Q> {
    /// The capacity that the client would like now.
    pub wants: Q,
    /// The capacity of the lease that expired, or nothing if there never was
    /// one. No default policy reads it: the lease is over.
    pub last_capacity: Option<Q>,
    /// The safe capacity of the last response, or nothing if it had none or
    /// if there never was a response.
    pub safe_capacity: Option<Q>,
}

/// The limit of a client between the expiry of its lease and the next grant.
///
/// The answer depends on the arguments only. A policy may return
/// [`Limit::Unlimited`] to turn the limit off while the allocator is away
/// (`docs/design/open-questions.md`, OQ-S18); no default policy does.
///
/// Source: Doorman design.md:283-291 and 393-395;
/// `docs/design/invariants.md`, I4. The three modes are those of design.md,
/// because the Go client only has the pessimistic one (client.go:340-347;
/// `docs/design/open-questions.md`, OQ-S1).
pub trait FallbackPolicy<Q> {
    /// What the client may admit until a new grant arrives.
    ///
    /// Source: Doorman design.md:283-291.
    fn limit(&self, expired: &Expired<Q>) -> Limit<Q>;
}

/// Admits nothing.
///
/// Meant for an offline batch job or a daemon that does not serve users. It is
/// the safest mode, but all use of the resource can stop while the allocator
/// is away.
///
/// Source: Doorman design.md:287; client.go:340-347.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pessimistic;

impl<Q: Quantity> FallbackPolicy<Q> for Pessimistic {
    fn limit(&self, _expired: &Expired<Q>) -> Limit<Q> {
        Limit::Rate(Q::ZERO)
    }
}

/// Acts as if all that the client wants was granted.
///
/// Meant for an online component that serves users, on a resource that is
/// protected against overload in another way too: the clients together can
/// exceed the capacity.
///
/// Source: Doorman design.md:288.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Optimistic;

impl<Q: Quantity> FallbackPolicy<Q> for Optimistic {
    fn limit(&self, expired: &Expired<Q>) -> Limit<Q> {
        Limit::Rate(expired.wants)
    }
}

/// Admits up to the safe capacity of the last response, or nothing if there
/// was none.
///
/// Meant for a client that follows what the resource asks of clients that
/// cannot reach the allocator: the safe capacity is configured with the
/// resource, or is an equal part of its capacity. It can be above what the
/// client wants.
///
/// Source: Doorman design.md:289-291; configuration.md, "`safe_capacity`";
/// resource.go:81-96 (where the value comes from).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SafeCapacity;

impl<Q: Quantity> FallbackPolicy<Q> for SafeCapacity {
    fn limit(&self, expired: &Expired<Q>) -> Limit<Q> {
        Limit::Rate(expired.safe_capacity.unwrap_or(Q::ZERO))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fallback_policy;

    /// Wants, last capacity, safe capacity; then the limits of the pessimistic,
    /// optimistic and safe modes.
    type Row = (u64, Option<u64>, Option<u64>, [u64; 3]);

    /// The table of `docs/design/lease-protocol.md`, "When a lease expires".
    #[test]
    fn each_mode_gives_the_limit_of_the_table() {
        let table: [Row; 12] = [
            (100, None, None, [0, 100, 0]),
            (100, None, Some(0), [0, 100, 0]),
            (100, None, Some(10), [0, 100, 10]),
            (100, Some(50), None, [0, 100, 0]),
            (100, Some(50), Some(0), [0, 100, 0]),
            (100, Some(50), Some(10), [0, 100, 10]),
            (0, None, None, [0, 0, 0]),
            (0, None, Some(0), [0, 0, 0]),
            (0, None, Some(10), [0, 0, 10]),
            (0, Some(50), None, [0, 0, 0]),
            (0, Some(50), Some(0), [0, 0, 0]),
            (0, Some(50), Some(10), [0, 0, 10]),
        ];
        for (wants, last_capacity, safe_capacity, limits) in table {
            let expired = Expired {
                wants,
                last_capacity,
                safe_capacity,
            };
            let got = [
                Pessimistic.limit(&expired),
                Optimistic.limit(&expired),
                SafeCapacity.limit(&expired),
            ];
            assert_eq!(got, limits.map(Limit::Rate), "{expired:?}");
        }
    }

    #[test]
    fn the_default_policies_conform() {
        let amounts = [0_u64, 1, 10, 100, u64::MAX];
        fallback_policy(&Pessimistic, true, &amounts);
        fallback_policy(&Optimistic, true, &amounts);
        fallback_policy(&SafeCapacity, false, &amounts);
    }
}
