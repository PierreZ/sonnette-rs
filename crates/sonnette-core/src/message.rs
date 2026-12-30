//! What a client and the allocator say to each other.
//!
//! The messages are plain values. The program that embeds sonnette carries
//! them, and picks the encoding: the feature `serde` derives `Serialize` and
//! `Deserialize`, nothing more. No message holds a point in time, because two
//! processes may have different clocks (`docs/design/deviations.md`, D2).

use core::num::NonZeroU64;

/// A client asks for capacity, for everything that it uses at once.
///
/// Source: Doorman doorman.proto:40-43 (`GetCapacityRequest`);
/// `docs/design/lease-protocol.md`, "Request". `seq` is added by
/// `docs/design/deviations.md`, D4.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Request<C, T, R, Q> {
    /// Who asks. Unique among the live clients.
    pub client: C,
    /// Grows with each request of this client. The response repeats it.
    pub seq: u64,
    /// One entry per (tenant, resource) that the client uses, always all of
    /// them.
    pub resources: Vec<ResourceRequest<T, R, Q>>,
}

/// What a client asks for one (tenant, resource).
///
/// Source: Doorman doorman.proto:30-35 (`ResourceRequest`);
/// `docs/design/lease-protocol.md`, "Request". The tenant is added by
/// `docs/design/deviations.md`, D7, and `has` is a capacity by D2. `clients` is
/// that of doorman.proto:73-83 (`PriorityBandAggregate`). There is
/// no priority (`docs/design/open-questions.md`, OQ-S17).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ResourceRequest<T, R, Q> {
    /// The tenant that the capacity is for. `()` where there are no tenants.
    pub tenant: T,
    /// The resource that the capacity is of.
    pub resource: R,
    /// The capacity that the client would like. Zero is allowed.
    pub wants: Q,
    /// The capacity of the lease that the client holds now. `None` when it
    /// holds none, or when the lease expired.
    pub has: Option<Q>,
    /// How many clients the entry stands for: 1 for a client. An allocator that
    /// asks for the clients below it says how many of them want more than zero,
    /// and at least 1. The entry gets the share of that many clients.
    ///
    /// Source: Doorman doorman.proto:75 (`num_clients`); `docs/design/tree.md`,
    /// "What a node asks"; `docs/design/deviations.md`, D23.
    pub clients: NonZeroU64,
}

/// The allocator answers one [`Request`].
///
/// Source: Doorman doorman.proto:68-71 (`GetCapacityResponse`);
/// `docs/design/lease-protocol.md`, "Response". `seq` is added by
/// `docs/design/deviations.md`, D4, and there is no mastership (D12).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Response<T, R, Q, D> {
    /// The `seq` of the request that this answers.
    pub seq: u64,
    /// One grant per entry of the request that names a configured resource.
    /// An entry for an unknown resource gets none.
    pub grants: Vec<Grant<T, R, Q, D>>,
}

/// The capacity that a client may use for one (tenant, resource).
///
/// Source: Doorman doorman.proto:47-51 (`ResourceResponse`) and 22-26
/// (`Lease`); `docs/design/lease-protocol.md`, "Response". The lease has a
/// length and not an expiry time by `docs/design/deviations.md`, D2, and the
/// tenant is added by D7.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Grant<T, R, Q, D> {
    /// The tenant, as in the request.
    pub tenant: T,
    /// The resource, as in the request.
    pub resource: R,
    /// What the client may use from now on.
    pub capacity: Q,
    /// How long the grant is valid. The client counts it from the moment it
    /// produced the request (`docs/design/deviations.md`, D3).
    pub lease_length: D,
    /// How long the client should wait before it asks again.
    pub refresh_interval: D,
    /// The capacity to use in safe mode, once the lease has expired.
    pub safe_capacity: Option<Q>,
}

/// A client gives back its leases on some (tenant, resource) pairs.
///
/// There is no answer. A lost release is harmless: the leases expire.
///
/// Source: Doorman doorman.proto:109-116 (`ReleaseCapacityRequest`);
/// `docs/design/lease-protocol.md`, "Release". The tenant is added by
/// `docs/design/deviations.md`, D7.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Release<C, T, R> {
    /// Who gives back.
    pub client: C,
    /// The (tenant, resource) pairs that the client stops using.
    pub resources: Vec<(T, R)>,
}

#[cfg(all(test, feature = "serde"))]
mod serde_tests {
    use super::*;
    use crate::NanosDuration;
    use core::fmt::Debug;
    use serde::{Serialize, de::DeserializeOwned};

    #[track_caller]
    fn round_trip<M: Serialize + DeserializeOwned + PartialEq + Debug>(message: &M) {
        let json = serde_json::to_string(message).unwrap();
        assert_eq!(&serde_json::from_str::<M>(&json).unwrap(), message);
    }

    #[test]
    fn a_request_survives_a_round_trip() {
        let entry = |tenant: &str, wants, has| ResourceRequest {
            tenant: tenant.to_owned(),
            resource: 7_u32,
            wants,
            has,
            clients: NonZeroU64::MAX,
        };
        round_trip(&Request {
            client: "client".to_owned(),
            seq: u64::MAX,
            resources: vec![
                entry("holds nothing", u64::MAX, None),
                entry("holds zero", 0, Some(0)),
                entry("holds some", 10, Some(5)),
            ],
        });
    }

    #[test]
    fn a_request_without_tenants_survives_a_round_trip() {
        round_trip(&Request {
            client: 1_u8,
            seq: 0,
            resources: vec![ResourceRequest {
                tenant: (),
                resource: 'r',
                wants: 3_u32,
                has: None,
                clients: NonZeroU64::MIN,
            }],
        });
    }

    #[test]
    fn a_response_survives_a_round_trip() {
        let grant = |safe_capacity| Grant {
            tenant: "tenant".to_owned(),
            resource: 7_u32,
            capacity: 100_u64,
            lease_length: NanosDuration::from_secs(60),
            refresh_interval: NanosDuration::from_secs(16),
            safe_capacity,
        };
        round_trip(&Response {
            seq: 3,
            grants: vec![grant(None), grant(Some(0)), grant(Some(12))],
        });
    }

    #[test]
    fn a_release_survives_a_round_trip() {
        round_trip(&Release {
            client: "client".to_owned(),
            resources: vec![("a".to_owned(), 1_u32), ("b".to_owned(), 2)],
        });
    }
}
