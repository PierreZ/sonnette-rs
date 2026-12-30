//! The types of the core with the default types filled in.
//!
//! An alias has no parameter for the limiter or the refresh policy:
//! Rust does not use the default of a parameter to infer a type, so
//! `Allocator::new` would then need an annotation.

use crate::{DoormanRefresh, EqualWeights, Nanos, NanosDuration, SafeCapacity, TokenBucket, core};

/// Splits the capacity of each resource between the clients that ask for it.
///
/// The parameters are the identifiers of clients (`C`), tenants (`T`) and
/// resources (`R`), and the weights of the tenants (`W`). It keeps its leases
/// in memory: see [`StoredAllocator`](crate::StoredAllocator) for the other way.
/// [`core::Allocator`] is the
/// generic type.
///
/// Source: Doorman server.go:726-811; `docs/design/api.md`, "The allocator".
pub type Allocator<C, T, R, W = EqualWeights> = core::Allocator<C, T, R, u64, Nanos, W>;

/// Asks an allocator for capacity, and admits work within what it got.
///
/// The parameters are the identifiers of clients (`C`), tenants (`T`) and
/// resources (`R`), and what the client does without a lease (`F`):
/// [`SafeCapacity`], [`Optimistic`](crate::Optimistic),
/// [`Pessimistic`](crate::Pessimistic) or your own
/// [`FallbackPolicy`](crate::FallbackPolicy). It has Doorman's timing and a
/// token bucket. [`core::Client`] is the generic type.
///
/// Source: Doorman client.go:128-545 and design.md:283-291;
/// `docs/design/api.md`, "The client".
pub type Client<C, T, R, F = SafeCapacity> = core::Client<C, T, R, u64, Nanos, F>;

/// A [`Client`] whose resources are on the allocators of a [`Ring`](crate::Ring).
///
/// The parameters are the identifiers of allocators (`A`), and those of [`Client`].
/// [`core::RingClient`] is the generic type.
///
/// Source: `DynamoDB` ATC'22 §4.2; `docs/design/ring.md`, "The client".
pub type RingClient<A, C, T, R, F = SafeCapacity> = core::RingClient<A, C, T, R, u64, Nanos, F>;

/// The policies and the parameters of a [`Client`] or a [`RingClient`].
///
/// `ClientConfig::default()` has the safe capacity mode, and `with_fallback`
/// picks another one:
///
/// ```
/// use sonnette::{Client, ClientConfig, Optimistic};
///
/// let config = ClientConfig::default().with_fallback(Optimistic);
/// let client: Client<u64, u64, u64, Optimistic> = Client::new(1, config);
/// ```
///
/// With another refresh policy or another limiter, give the configuration to
/// [`core::Client`], the generic type.
///
/// Source: Doorman client.go:103-126; `docs/design/api.md`, "The client".
pub type ClientConfig<F = SafeCapacity> =
    core::ClientConfig<NanosDuration, F, DoormanRefresh<NanosDuration>, TokenBucket<u64, Nanos>>;

/// The capacity of a resource, and how the allocator leases it.
///
/// Source: Doorman doorman.proto:138-190; `docs/design/api.md`, "The
/// allocator".
pub type ResourceConfig = core::ResourceConfig<u64, NanosDuration>;

/// What [`Allocator`]'s `status` says about one resource.
///
/// Source: Doorman resource.go:168-188.
pub type ResourceStatus = core::ResourceStatus<u64>;

/// What a client holds of one (tenant, resource).
///
/// Source: Doorman doorman.proto:20-26.
pub type Lease = core::Lease<u64, Nanos>;

/// What the allocator above granted to an [`Allocator`] that has one, for one
/// (tenant, resource).
///
/// Source: Doorman resource.go:62-70; `docs/design/tree.md`.
pub type ParentLease = core::ParentLease<u64, Nanos>;

/// An [`Allocator`] whose capacity is a lease from another one, which it asks for by
/// itself.
///
/// The parameters are the identifiers of clients and nodes (`C`), tenants (`T`) and
/// resources (`R`). [`core::Node`] is the generic type.
///
/// Source: Doorman design.md:96-108, 418-426; `docs/design/tree.md`.
pub type Node<C, T, R> = core::Node<C, T, R, u64, Nanos>;

/// A [`Node`] below the allocators of a [`Ring`](crate::Ring), each the root of some of
/// the resources.
///
/// The parameters are the identifiers of the roots (`A`), and those of [`Node`].
/// [`core::RingNode`] is the generic type.
///
/// Source: `docs/design/ring.md`, "With a tree".
pub type RingNode<A, C, T, R> = core::RingNode<A, C, T, R, u64, Nanos>;

/// How a [`Node`] or a [`RingNode`] asks the allocator above it.
///
/// Source: Doorman client.go:103-126; `docs/design/tree.md`, "When a node asks".
pub type NodeConfig = core::NodeConfig<NanosDuration, DoormanRefresh<NanosDuration>>;

/// Refuses work when the machine that does it is full, and tells when some of
/// the work should move.
///
/// The parameters are the identifiers of tenants (`T`) and their weights
/// (`W`). [`core::Machine`] is the generic type.
///
/// Source: `docs/design/machine-limit.md`; `docs/design/deviations.md`, D25.
pub type Machine<T, W = EqualWeights> = core::Machine<T, u64, Nanos, W>;

/// What a [`Machine`] says about itself, for a program that talks to a
/// balancer.
///
/// Source: `docs/design/machine-limit.md`, "The report".
pub type MachineReport<T> = core::MachineReport<T, NanosDuration>;

/// What a client asks for. The program carries it to the allocator.
///
/// Source: Doorman doorman.proto:37-43; `docs/design/lease-protocol.md`,
/// "Messages".
pub type Request<C, T, R> = core::Request<C, T, R, u64>;

/// One line of a [`Request`].
///
/// Source: Doorman doorman.proto:30-35; `docs/design/lease-protocol.md`,
/// "Messages".
pub type ResourceRequest<T, R> = core::ResourceRequest<T, R, u64>;

/// The answer to a [`Request`]. The program carries it back to the client.
///
/// Source: Doorman doorman.proto:59-71; `docs/design/lease-protocol.md`,
/// "Messages".
pub type Response<T, R> = core::Response<T, R, u64, NanosDuration>;

/// One line of a [`Response`].
///
/// Source: Doorman doorman.proto:47-51; `docs/design/lease-protocol.md`,
/// "Messages".
pub type Grant<T, R> = core::Grant<T, R, u64, NanosDuration>;

/// One change of what is saved of an allocator. A [`LeaseStorage`] gets them.
///
/// Source: `docs/design/deviations.md`, D33.
///
/// [`LeaseStorage`]: crate::LeaseStorage
pub type LeaseChange<C, T, R> = core::LeaseChange<C, T, R, u64, NanosDuration>;

/// What is saved of the lease of one (tenant, client) on a resource.
///
/// Source: `docs/design/deviations.md`, D33.
pub type SavedLease<C, T> = core::SavedLease<C, T, u64, NanosDuration>;

/// What an allocator that takes over a resource knows of it.
///
/// Source: `docs/design/deviations.md`, D33.
pub type SavedResource<C, T> = core::SavedResource<C, T, u64, NanosDuration>;
