# The crates and their API

This file gives the public API: the types, the traits and why each trait
exists. The names and signatures are those of the code, without most of the bounds,
and an `impl` is written without its parameters. The documentation of the crates has
the details.

## Crates

```text
crates/
  sonnette-core/   published. The sans-IO core.
  sonnette/        published. Re-exports the core, defaults, examples.
  sonnette-sim/    never published. The moonpool simulation.
```

`sonnette-core` depends on nothing at run time by default. Its features:

| Feature | Adds |
|---|---|
| `serde` | `Serialize` and `Deserialize` on the messages, not on the configuration: it holds a trait object |
| `testing` | The conformance suites of the traits, as public functions |

`sonnette` (OQ-P1) depends on `sonnette-core` only. It re-exports all of
it, passes the `serde` and `testing` features through, has a `prelude`, and
holds the examples that a new user reads first. It is the place for
what needs more than the core: the allocator with stored leases.

In `sonnette`, the types that a program holds and sends are aliases with the
default types filled in (`u64` nanoseconds, `u64` quantity, `TokenBucket`,
`DoormanRefresh`):

```rust
pub type Allocator<C, T, R, W = EqualWeights> = …;
pub type Client<C, T, R, F = SafeCapacity> = …;
pub type ClientConfig<F = SafeCapacity> = …;
pub type ResourceConfig = …;
// Also RingClient, Node, RingNode, NodeConfig, Machine, MachineReport, ResourceStatus,
// Lease, ParentLease, Request, ResourceRequest, Response, Grant, LeaseChange,
// SavedLease, SavedResource.
```

The fallback mode is a parameter, not one alias per mode:
`ClientConfig::default().with_fallback(Pessimistic)` picks it. The
limiter and the refresh policy are not parameters, because Rust does not use
the default of a parameter to infer a type: `Allocator::new` would need an
annotation. A program that replaces one of them, the quantity or the time
takes the generic type of the same name in `sonnette::core`. The traits, and
the types that only an implementation of a trait meets, stay generic.

Each published crate has at least one runnable example in `examples/`
(asked by Pierre in the project chat).

## Type parameters

The core never names a concrete identifier, time or quantity.

| Parameter | Bound | Default |
|---|---|---|
| Client, tenant, resource identifiers | `Ord + Clone + Debug` | none: the caller's types. `()` as tenant turns the tenant level off |
| `Timestamp` and its `Duration` | the trait below | `Nanos` and `NanosDuration`: `u64` nanoseconds since an origin that the caller chooses. `core::time::Duration` implements both traits too |
| `Quantity` | the trait below | `u64` |

The bound of an identifier has a name, the trait `Id`, which every such type has by
itself. One that is on a ring is a `RingKey` too.

## Traits

Each trait stands where the sources show a choice, or where projects
differ. Each has a default implementation and a conformance suite behind
the `testing` feature.

| Trait | What varies | Default | Source of the variation | Dispatch |
|---|---|---|---|---|
| `Timestamp`, `Duration` | What time is for the caller | `u64` nanoseconds | D1: Doorman calls `time.Now()` | generic |
| `Quantity` | What a capacity is measured in | `u64` | design.md:116: the unit is the caller's | generic |
| `Algorithm` | How a capacity is split | None, Static, FairShare, ProportionalShare | doorman.proto:138-146 | trait object: the configuration of a resource picks one at run time |
| `GroupAlgorithm` | How the capacities of a resource group are split | `Drf` | UCB/EECS-2011-18, §4 and §5 | trait object, as `Algorithm` |
| `Weights` | How much each tenant counts | 1 for all | D13 | generic |
| `LeaseStorage` (in `sonnette`) | Where leases are saved, and what a failure means | none: the leases are in memory only. `MemoryStorage` for tests | D33; resource.go:138 asks for other stores | generic |
| `FallbackPolicy` | What a client does when a lease expires | pessimistic, optimistic, safe capacity | design.md:283-291 | generic |
| `RefreshPolicy` | When a client asks again | Doorman's timing | client.go:380-395; design.md:386-391 | generic |
| `LocalLimiter` | How a client enforces a grant | token bucket | ATC'22 §4.2; ratelimiter.go is another one | generic (hot path) |
| `RingKey` | Which bytes place an identifier on a ring | strings and integers of a fixed size | Dynamo §4.1; OQ-S52 | generic |

### `Timestamp` and `Duration`

```rust
pub trait Duration: Copy + Ord + Debug {
    const ZERO: Self;
    fn as_nanos(self) -> u128;
    fn from_nanos(nanos: u128) -> Self; // saturates
    // Provided: mul_ratio(num, den) (rounded down).
}
pub trait Timestamp: Copy + Ord + Debug {
    type Duration: Duration;
    fn saturating_add(self, d: Self::Duration) -> Self;
    fn saturating_duration_since(self, earlier: Self) -> Self::Duration;
}
```

`Nanos` and `NanosDuration` convert from a `core::time::Duration`
(saturating), and `NanosDuration` converts back (exact). So a program passes
`instant.elapsed().into()` as `now`, and can sleep until a time that the core
gave.

The core never asks for the current time. Every method that needs it takes
`now`. If a caller passes a `now` that is earlier than one it passed
before, the core uses the later of the two (OQ-S12).

### `Quantity`

```rust
pub trait Quantity: Copy + Ord + Debug {
    const ZERO: Self;
    /// A count of the smallest unit. Keeps the order.
    fn to_units(self) -> u64;
    /// The largest value that is at most `units`.
    fn from_units(units: u64) -> Self;
    // Provided: from_units_saturating, saturating_add, saturating_sub,
    // mul_ratio(num, den) (rounded down), cmp_ratio (exact).
}
```

An amount is a count of its smallest unit, so a product of two amounts is
exact in 128 bits and an implementation writes two conversions, no
arithmetic. `u64` and `u32` implement it; a fixed-point type can. No
algorithm names `f64` (D5).

### `Algorithm`

```rust
pub struct Claim<Q> { pub wants: Q, pub weight: NonZeroU64 }

pub trait Algorithm<Q: Quantity>: Debug + Send + Sync {
    /// The share of `claims[requester]` when `capacity` is split between
    /// all `claims`. The claims are in key order, and the position breaks
    /// ties, so that rounding never hands out the same unit twice.
    /// Pure: no state, no time.
    fn share(&self, capacity: Q, claims: &[Claim<Q>], requester: usize) -> Q;
    /// False for None and Static: the allocator then grants the share as
    /// it is, per client, without the tenant level.
    fn respects_capacity(&self) -> bool { true }
}
```

[algorithms.md](algorithms.md) has the contract and each algorithm. The
trait is object-safe. `Send + Sync` lets an allocator that holds a
`Box<dyn Algorithm<Q>>` move between threads. `NoAlgorithm` and `Static`
are the two that do not respect the capacity.

### `GroupAlgorithm`

```rust
/// What one participant wants on each resource of the group.
pub struct GroupClaim<Q> { pub wants: Vec<Q>, pub weight: NonZeroU64 }

pub trait GroupAlgorithm<Q: Quantity>: Debug + Send + Sync {
    /// The shares of `claims[requester]`, one per resource, when `capacities`
    /// are split between all `claims`. `wants` has the order of `capacities`.
    /// On each resource, the shares of all claims add up to the capacity at
    /// most. The position of a claim breaks ties. Pure: no state, no time.
    /// Never more than the claim wants.
    fn shares(&self, capacities: &[Q], claims: &[GroupClaim<Q>], requester: usize) -> Vec<Q>;
}

pub struct Drf;
```

[dimensions.md](dimensions.md) has the algorithm. There is no
`respects_capacity`: a group always does. The allocator calls it twice, between
tenants and then between the clients of the tenant.

### `Weights`

```rust
pub trait Weights<T> { fn weight(&self, tenant: &T) -> NonZeroU64; }
```

`EqualWeights` gives 1 to every tenant.

### `LeaseStorage`

In `sonnette`, because it is asynchronous. Optional: only `StoredAllocator` uses it.

```rust
pub trait LeaseStorage<C, T, R, Q = u64, D = NanosDuration> {
    type Error;
    /// Takes over a resource, or all the resources of a group. An error: not yet.
    fn load(&self, resources: &[R], version: u64, check_validity: D)
        -> impl Future<Output = Result<Loaded<C, T, R, Q, D>, Self::Error>>;
    /// Checks the terms, and saves. An error: the allocator does not answer.
    fn save(&self, owned: &[Owned<R>], changes: &[LeaseChange<C, T, R, Q, D>])
        -> impl Future<Output = Result<Saved<R>, Self::Error>>;
}
pub struct Owned<R> { pub resource: R, pub term: u64 }
pub enum Loaded<C, T, R, Q, D> {
    Leases { term: u64, leases: Vec<(R, SavedLease<C, T, Q, D>)>, complete: bool,
             /// The longest one that the resources were ever loaded with.
             check_validity: D },
    StartEmpty { term: Option<u64> },
    NotYet,
}
pub enum Saved<R> { Done, AnswerAnyway, NotOwner(Vec<R>) }
```

An implementation writes `async fn`. The futures need not be `Send`; when they are, so
are those of `StoredAllocator`. `MemoryStorage` is for tests and examples. A `&S`, an
`Arc<S>` and an `Rc<S>` are storages too.

[failover.md](failover.md), "Stored leases", has the rules. The leases in memory have no
trait (D33).

### `FallbackPolicy`

```rust
pub enum Limit<Q> { Rate(Q), Unlimited }
pub struct Expired<Q> { pub wants: Q, pub last_capacity: Option<Q>, pub safe_capacity: Option<Q> }
pub trait FallbackPolicy<Q> { fn limit(&self, expired: &Expired<Q>) -> Limit<Q>; }
```

`Pessimistic`, `Optimistic`, `SafeCapacity`
([lease-protocol.md](lease-protocol.md)). `Unlimited` exists for a custom
policy that turns the limit off when the allocator is away
(configuration.md, "safe_capacity": the value −1). `SafeCapacity` can give more
than `wants`: the table does not cap it.

### `RefreshPolicy`

```rust
pub struct RefreshState<I: Timestamp> {
    pub now: I,
    pub last_request: Option<I>, pub last_response: Option<I>,
    /// The smallest one granted. `None` also if something asked for has no lease.
    pub refresh_interval: Option<I::Duration>,
    /// In a row, and the time of the last one.
    pub failures: u32, pub last_failure: Option<I>,
    /// Both since the last request.
    pub resource_added: bool, pub demand_change: DemandChange,
}
pub trait RefreshPolicy<I: Timestamp> {
    /// When to send the next request. At or before `now`: it is due.
    fn next_request(&self, state: &RefreshState<I>) -> I;
}
```

The client builds the state while no request waits for an answer.
`DemandChange::between(before, now)` is the ratio of two `wants`, the same up
and down, and `reaches(percent)` compares it with a threshold. It is ordered, and a
client with several resources passes the largest. The type of the quantity does not reach the trait.

`DoormanRefresh<D>`, the default, is the table of
[lease-protocol.md](lease-protocol.md), "When the client asks". Its
parameters are `with_minimum_interval(d)`, `with_backoff(base,
growth_percent, maximum)` and `with_demand_change(percent)`; the factors are
in percent because there is no `f64` (D5).

### `LocalLimiter`

```rust
pub trait LocalLimiter<Q, I: Timestamp> {
    /// Until the first call, the limiter admits nothing.
    fn set_limit(&mut self, now: I, limit: Limit<Q>);
    fn try_acquire(&mut self, now: I, n: Q) -> bool;
    /// The earliest time at which `n` could be acquired, if ever: `now`
    /// exactly when `try_acquire` would admit it now. For a caller that wants to wait (Doorman's `Wait`, ratelimiter.go:214-228).
    fn next_available(&self, now: I, n: Q) -> Option<I>;
}
```

A limiter may admit less than its limit, never more. `TokenBucket<Q, I>` is
the default: `TokenBucket::default()` holds one second of tokens and
`TokenBucket::with_window(window)` another amount. Both start empty
(OQ-S23), and neither needs the time.

## The messages

```rust
pub struct Request<C, T, R, Q> { pub client: C, pub seq: u64, pub resources: Vec<ResourceRequest<T, R, Q>> }
pub struct ResourceRequest<T, R, Q> { pub tenant: T, pub resource: R, pub wants: Q, pub has: Option<Q>,
                                      pub clients: NonZeroU64 } // 1 for a client
pub struct Response<T, R, Q, D> { pub seq: u64, pub grants: Vec<Grant<T, R, Q, D>> }
pub struct Grant<T, R, Q, D> { pub tenant: T, pub resource: R, pub capacity: Q, pub lease_length: D,
                               pub refresh_interval: D, pub safe_capacity: Option<Q> }
pub struct Release<C, T, R> { pub client: C, pub resources: Vec<(T, R)> }
```

[lease-protocol.md](lease-protocol.md), "Messages", says what each field
means.

## The allocator

```rust
pub struct Allocator<C, T, R, Q, I, W = EqualWeights> { … }

impl Allocator {
    /// A new allocator. Every resource is in learning mode, counted from `now`.
    pub fn new(now: I, weights: W) -> Self;
    /// Adds or replaces the configuration of a resource. The end of learning
    /// mode is fixed when the resource is added.
    /// Keeps the leases of a resource that exists.
    pub fn set_resource(&mut self, now: I, resource: R, config: ResourceConfig<Q, D>);
    /// Takes a resource over from another allocator, with what is known of its
    /// leases. Learning mode counts from `now`, unless `saved` is complete.
    pub fn take_over(&mut self, now: I, resource: R, config: ResourceConfig<Q, D>,
                     saved: SavedResource<C, T, Q, D>);
    /// Stops serving it, for another allocator. Its leases are still out.
    pub fn give_up(&mut self, resource: &R) -> Option<ResourceConfig<Q, D>>;
    /// Forgets it: its leases count no more.
    pub fn remove_resource(&mut self, resource: &R);
    /// Decides these resources together. A resource that was in another
    /// group leaves it. One that is not configured does not count until it is.
    pub fn set_group(&mut self, resources: impl IntoIterator<Item = R>,
                     algorithm: Box<dyn GroupAlgorithm<Q>>);
    /// Each resource of the group of `resource` is on its own again.
    pub fn remove_group(&mut self, resource: &R);
    /// `resource` and those that are decided together with it.
    pub fn group(&self, resource: &R) -> Vec<R>;
    /// Off by default. Then `take_changes` has what a program saves.
    pub fn record_changes(&mut self);
    pub fn take_changes(&mut self) -> Vec<LeaseChange<C, T, R, Q, D>>;
    /// Replaces the weights. They apply from the next decision.
    pub fn set_weights(&mut self, weights: W);
    pub fn on_request(&mut self, now: I, request: &Request) -> Response;
    pub fn on_release(&mut self, now: I, release: &Release);
    /// Removes expired leases of every resource. Optional: `on_request`
    /// cleans the resources it touches.
    pub fn on_tick(&mut self, now: I);
    pub fn status(&self, now: I, resource: &R) -> Option<ResourceStatus<Q>>;
    pub fn has_resource(&self, resource: &R) -> bool;
    /// The configured resources, in order.
    pub fn resources(&self) -> impl Iterator<Item = &R>;
    /// The leases that `status` sums, in key order: who holds what.
    pub fn for_each_lease(&self, now: I, resource: &R, f: impl FnMut(&T, &C, &StoredLease<Q, I>));
}

pub struct StoredLease<Q, I> { pub has: Q, pub wants: Q, pub clients: NonZeroU64, pub expiry: I,
                               pub refresh_interval: D }
/// What is saved: no time.
pub struct SavedLease<C, T, Q, D> { pub tenant: T, pub client: C, pub has: Q, pub wants: Q,
                                    pub clients: NonZeroU64, pub lease_length: D }
pub struct SavedResource<C, T, Q, D> { pub leases: Vec<SavedLease<C, T, Q, D>>, pub complete: bool }
pub enum LeaseChange<C, T, R, Q, D> {
    Set { resource: R, lease: SavedLease<C, T, Q, D> },
    Gone { resource: R, tenant: T, client: C },
    Cleared { resource: R }, Learning { resource: R }, Learned { resource: R },
} // and resource(): the one that it is about

/// The sums are in units (`Quantity::to_units`), so they are exact. Expired leases do not count.
pub struct ResourceStatus<Q> { pub sum_has: u128, pub sum_wants: u128, pub leases: usize,
                               pub capacity: Q, pub in_learning_mode: bool }

impl ResourceConfig<Q, D> {
    pub fn new(capacity: Q, algorithm: Box<dyn Algorithm<Q>>, lease_length: D, refresh_interval: D)
        -> Result<Self, ConfigError>;
    pub fn with_learning_mode_duration(self, duration: D) -> Self; // default: the lease length
    pub fn with_safe_capacity(self, capacity: Q) -> Self; // default: capacity / number of clients
    // And one getter per field.
}
pub enum ConfigError { ZeroRefreshInterval, ZeroLeaseLength, LeaseShorterThanRefresh }
```

The fields of `ResourceConfig` are private and `new` validates them, so an
invalid configuration does not exist and `set_resource` cannot fail.

`set_group` cannot fail, and applies from the next decision, as `set_weights`.
A group has no name: any of its resources stands for it. While a resource is in a
group, the `Algorithm` of its configuration is not used; it applies again when
the resource leaves. `remove_resource` also takes the resource out of its group
(OQ-S33).

Source: doorman.proto:138-190; server.go:726-811; resource.go:100-113,
190-204 for `status` (sum of has, sum of wants, count, capacity, in
learning mode), 205-210 for `for_each_lease`; server.go:188-219 for
`set_weights` and 930-945 for `resources`.

### With stored leases

In `sonnette`. An `Allocator` that saves before it answers.

```rust
pub struct StoredAllocator<C, T, R, S, W = EqualWeights, Q = u64, I = Nanos> { … }

impl StoredAllocator {
    pub fn new(now: I, weights: W, storage: S) -> Self;
    pub fn ignoring_marks(self) -> Self;
    /// Zero by default. A load is then followed by a pause of twice this time.
    pub fn with_check_validity(self, validity: D) -> Self;
    /// The version of the list of allocators (ring.md). It only goes up. After `give_up`.
    pub fn set_list_version(&mut self, version: u64);
    // As `Allocator`: set_resource, remove_resource, set_group, remove_group,
    // set_weights, on_release. A resource is not served before its load.
    /// With all its group. Returns the configurations, and forgets them.
    pub fn give_up(&mut self, resource: &R) -> Vec<(R, ResourceConfig<Q, D>)>;

    pub async fn load(&mut self, clock: impl Fn() -> I, resource: &R) -> Result<bool, S::Error>;
    /// The same in three steps, to answer for other resources during the load.
    pub fn begin_load(&self, resource: &R) -> Option<Load<R, D>>;
    pub fn finish_load(&mut self, now: I, load: &Load<R, D>, loaded: Loaded) -> bool;
    /// The loads that are due.
    pub fn loads(&self) -> Vec<Load<R, D>>;
    pub fn is_served(&self, resource: &R) -> bool;
    /// The end of the pause of a resource that is loaded and not served yet.
    pub fn starts_at(&self, resource: &R) -> Option<I>;

    /// On an error, send no response.
    pub async fn on_request(&mut self, now: I, request: &Request) -> Result<Response, S::Error>;
    pub async fn on_requests(&mut self, now: I, requests: impl IntoIterator<Item = &Request>)
        -> Result<Vec<Response>, S::Error>;
    pub async fn on_tick(&mut self, now: I) -> Result<(), S::Error>;
    /// To read the status and the leases.
    pub fn allocator(&self) -> &Allocator<C, T, R, Q, I, W>;
    pub fn storage(&self) -> &S;
}
pub struct Load<R, D> { pub resources: Vec<R>, pub version: u64, pub check_validity: D }
```

The time of a load is read after it, because the leases count from then. A load does
not borrow the allocator between its two halves, so no response waits for one.

## An allocator below another one

[tree.md](tree.md) has the behaviour. The capacity of a resource is then not in its
configuration: it is one lease per tenant, from the allocator above.

```rust
impl ResourceConfig<Q, D> {
    /// Its own capacity and safe capacity are not used.
    pub fn with_capacity_from_parent(self) -> Self;
    pub fn capacity_is_from_parent(&self) -> bool;
}

/// `expiry` is on the clock of this allocator, counted as a client does (D3).
pub struct ParentLease<Q, I> { pub capacity: Q, pub expiry: I, pub safe_capacity: Option<Q> }

impl Allocator { // and `StoredAllocator`, for the first one
    /// Takes the new capacity, and the later of the two ends (D24). False if the
    /// capacity of the resource does not come from a parent.
    pub fn set_parent_lease(&mut self, now: I, tenant: T, resource: &R,
                            lease: ParentLease<Q, I>) -> bool;
    /// `None` when it has expired.
    pub fn parent_lease(&self, now: I, tenant: &T, resource: &R) -> Option<ParentLease<Q, I>>;
}
```

It is a mark on the configuration, and not another type of allocator, because
everything else is the same: the books, learning mode, the groups, the stored leases.
`for_each_lease` gives what a node sums up for its own request.

### A node

```rust
impl ResourceConfig<Q, D> {
    /// The configuration of a node `level` steps below the root: the same, with
    /// the refresh interval halved `level` times, but never to zero.
    pub fn at_level(self, level: u32) -> Self;
}

/// An allocator for what is below, a client of what is above.
pub struct Node<C, T, R, Q, I, P = DoormanRefresh<D>> { … }

impl Node {
    /// `id` is the identifier of the node at its parent.
    pub fn new(now: I, id: C, config: NodeConfig<D, P>) -> Self;
    // Below, as `Allocator`: set_resource, remove_resource, set_group,
    // remove_group, on_request, on_release, on_tick.
    // Above, as `Client`: poll, next_poll, on_response, on_send_failed.
    /// To read the status, the leases below, and the leases from the parent.
    pub fn allocator(&self) -> &Allocator<C, T, R, Q, I>;
}

impl Default for NodeConfig { … } // as `ClientConfig`
impl NodeConfig<D, P> {
    // As `ClientConfig`: with_refresh, with_request_timeout,
    // with_max_clock_drift, with_first_seq.
}
```

A node has no `Weights`: only the root splits between tenants. `NodeConfig` has
the refresh policy, the request timeout, the drift bound and the first `seq`, as
`ClientConfig`, and no fallback and no limiter. A node of the middle is a client
of the same type `C` as a machine, because an allocator can serve both. `set_resource`
marks the configuration `with_capacity_from_parent`, so the configuration of the root
with `at_level` is all that a program writes. A node and a client share their code for
the requests: `poll`, `next_poll` and the rules for an answer that counts are the same.

## A ring

[ring.md](ring.md) has the behaviour.

```rust
/// The bytes that place an identifier on the ring: the same on every machine and in
/// every version. Resources of one group give the same bytes.
pub trait RingKey { fn ring_key(&self) -> impl AsRef<[u8]>; }

/// A list of allocators and its version.
pub struct Ring<A> { … }

impl<A: Id + RingKey> Ring<A> {
    /// Each allocator with its weight. The order does not matter.
    pub fn new(version: u64, allocators: impl IntoIterator<Item = (A, NonZeroU16)>) -> Self;
    pub fn version(&self) -> u64;
    /// `None` when the list is empty.
    pub fn owner<R: RingKey + ?Sized>(&self, resource: &R) -> Option<&A>;
    /// Of these resources, which ones `me` gains and gives up with `next`. `None` if
    /// the version of `next` is not above this one. If it is more than one above, a list
    /// was missed: what `me` owns by both is in both.
    pub fn moves<R: RingKey + Clone>(&self, next: &Self, me: &A, resources: impl IntoIterator<Item = R>)
        -> Option<Moves<R>>;
}
pub struct Moves<R> { pub gained: Vec<R>, pub given_up: Vec<R> }
```

```rust
/// A `Client` of several allocators.
pub struct RingClient<A, C, T, R, Q, I, F, P, L> { … }

impl RingClient {
    pub fn new(id: C, config: ClientConfig<D, F, P, L>, ring: Ring<A>) -> Self;
    /// False, with no change, if the version is not above the current one.
    pub fn set_ring(&mut self, now: I, ring: Ring<A>) -> bool;
    pub fn ring(&self) -> &Ring<A>;
    /// A request that is due, and where to send it. Call it until it gives `None`.
    pub fn poll(&mut self, now: I) -> Option<(A, Request)>;
    /// The release goes to the owner by the current list.
    pub fn remove(&mut self, now: I, tenant: &T, resource: &R) -> Option<(A, Release)>;
    // All the rest as `Client`: a response is matched by its `seq`.
}
```

`RingKey` is a trait because `std::hash::Hash` may give other values on another
platform or in another version. The hash itself is not a choice: every process must
have the same one. An allocator needs no type of its own for a ring: the program calls
`moves` when it has a new list, and adds and gives up resources with `take_over` and
`give_up`.

`Client` and `RingClient` are two types around the same state, which has an owner for
each entry and a timer for each owner. A `Client` has one owner without a name, so it
needs no ring and its identifiers no `RingKey`.

### A node below a ring

[ring.md](ring.md), "With a tree", has the behaviour.

```rust
/// A `Node` directly below the roots, which are on a ring.
pub struct RingNode<A, C, T, R, Q, I, P = DoormanRefresh<D>> { … }

impl RingNode {
    pub fn new(now: I, id: C, config: NodeConfig<D, P>, ring: Ring<A>) -> Self;
    /// As `RingClient`: false, with no change, if the version is not above the current one.
    pub fn set_ring(&mut self, now: I, ring: Ring<A>) -> bool;
    pub fn ring(&self) -> &Ring<A>;
    /// A request that is due, and the root to send it to. Call it until it gives `None`.
    pub fn poll(&mut self, now: I) -> Option<(A, Request)>;
    // All the rest as `Node`: a response is matched by its `seq`.
}
```

`Node` and `RingNode` are two types around the same state, as `Client` and `RingClient`
are. The clients of a `RingNode` are plain `Client`s: for them it is one allocator.

## The client

```rust
impl Client {
    pub fn new(id: C, config: ClientConfig<D, F, P, L>) -> Self;
    /// Starts to use a (tenant, resource). Asks for capacity at the next poll.
    /// False, with no change, if it is used already.
    pub fn add(&mut self, now: I, tenant: T, resource: R, wants: Q) -> bool;
    pub fn set_wants(&mut self, now: I, tenant: &T, resource: &R, wants: Q);
    /// Stops using it. Returns the release to send.
    pub fn remove(&mut self, now: I, tenant: &T, resource: &R) -> Option<Release>;

    /// The request to send now, if one is due.
    pub fn poll(&mut self, now: I) -> Option<Request>;
    /// When `poll` will next return a request, so the caller can set a timer.
    pub fn next_poll(&self, now: I) -> Option<I>;
    pub fn on_response(&mut self, now: I, response: &Response);
    pub fn on_send_failed(&mut self, now: I, seq: u64);

    /// Never `Refusal::MachineBusy`, as `try_acquire_all`.
    pub fn try_acquire(&mut self, now: I, tenant: &T, resource: &R, n: Q) -> Result<(), Refusal>;
    /// All or nothing over several resources.
    pub fn try_acquire_all(&mut self, now: I, tenant: &T, needs: &[(R, Q)]) -> Result<(), Refusal>;
    /// The quotas and the machine together: from all of them or from none.
    pub fn try_acquire_on(&mut self, now: I, machine: &mut Machine<T, Q, I, W>, cost: Q,
                          tenant: &T, needs: &[(R, Q)]) -> Result<(), Refusal>;
    /// The earliest time at which `try_acquire` admits `n` under the limit in
    /// force: `now` exactly when it would now, `None` when it never does.
    pub fn next_available(&mut self, now: I, tenant: &T, resource: &R, n: Q) -> Option<I>;
    /// The same for `try_acquire_all`.
    pub fn next_available_all(&mut self, now: I, tenant: &T, needs: &[(R, Q)]) -> Option<I>;
    /// The same for `try_acquire_on`.
    pub fn next_available_on(&mut self, now: I, machine: &Machine<T, Q, I, W>, cost: Q,
                             tenant: &T, needs: &[(R, Q)]) -> Option<I>;
    /// The limit in force: that of the lease, or of the fallback.
    pub fn limit(&mut self, now: I, tenant: &T, resource: &R) -> Option<Limit<Q>>;
    /// The lease alone, if there is one that has not expired.
    pub fn lease(&self, now: I, tenant: &T, resource: &R) -> Option<Lease<Q, I>>;
}

pub struct Lease<Q, I> { pub capacity: Q, pub expiry: I, pub refresh_interval: D }

/// Why work was refused, in the order of the checks. It implements `Error`.
pub enum Refusal { NotInUse, TooLarge, TenantOverQuota, MachineBusy }

impl Default for ClientConfig { … } // SafeCapacity, DoormanRefresh, TokenBucket
impl ClientConfig {
    pub fn with_fallback(self, fallback: F2) -> ClientConfig<D, F2, P, L>;
    pub fn with_refresh(self, refresh: P2) -> ClientConfig<D, F, P2, L>;
    pub fn with_limiter(self, limiter: L2) -> ClientConfig<D, F, P, L2>;
    pub fn with_request_timeout(self, request_timeout: D) -> Self; // default: 5 s
    pub fn with_max_clock_drift(self, parts_per_million: u32) -> Self; // default: 50 000
    pub fn with_first_seq(self, first_seq: u64) -> Self; // default: 0
}
```

The limiter of the configuration is a prototype: each (tenant, resource)
gets a clone of it. So a limiter needs `Clone`, and the type of a client can
be written down, which a closure would prevent. The drift is in parts per
million because there is no `f64` (D5). For something that the
client does not use, `limit` and `lease` answer `None` and `try_acquire`
refuses with `NotInUse`. `next_poll` and `lease` take `&self` and do not record
the time that they are given.

`next_available` is for a program that waits, or that answers "retry after"
(Doorman's `Wait`, ratelimiter.go:214-228). It reserves nothing, and it does
not look past the end of the lease (OQ-S28).

`Refusal` can be matched without a wildcard: a program must react to each reason
in its own way. [machine-limit.md](machine-limit.md), "The answer to an acquire",
has the order. The client does not hold the `Machine`, because several clients
can work on one machine; the program passes it to each call.

`with_first_seq` is for a client that restarts under the same identifier
(OQ-S26).

Source: client.go:128-140 (`Ask`, `Release`, `Capacity`), 216-304, 313-396.

The brief suggested `on_leases(now, leases)` and a `Lease` with an expiry
in the message. Here the message carries durations and the client computes
the expiry on its own clock (D2, D3), so the method takes the whole
response.

## The machine

[machine-limit.md](machine-limit.md) has the rules. `Client::try_acquire_on` asks
the quotas and the machine together.

```rust
/// Whole percent. Can be above 100.
pub struct Percent(pub u32);

pub struct Machine<T, Q, I, W = EqualWeights> { … }

impl Machine {
    pub fn new(now: I, config: MachineConfig, weights: W) -> Self;
    /// Ends the period that started at the last call.
    pub fn set_usage(&mut self, now: I, usage: Percent);
    /// For work without a quota. `Client::try_acquire_on` uses the same check.
    pub fn try_acquire(&mut self, now: I, tenant: &T, cost: Q) -> bool;
    pub fn next_available(&self, now: I, tenant: &T, cost: Q) -> Option<I>;
    pub fn should_rebalance(&self) -> bool;
    pub fn report(&self, now: I) -> MachineReport<T, D>;
}

impl MachineConfig {
    pub fn new(signal: Percent, limit: Percent) -> Result<Self, MachineConfigError>;
    pub fn with_margin(self, margin: Percent) -> Result<Self, MachineConfigError>; // default: 5
    // and signal(), limit(), margin()
}
pub enum MachineConfigError { SignalAboveLimit, MarginNotBelowSignal }

pub struct MachineReport<T, D> {
    pub usage: Option<(Percent, D)>, // and its age
    pub limiting: bool, pub rebalance: bool,
    pub period: Option<D>, pub tenants: Vec<TenantLoad<T>>, // the heaviest first
}
pub struct TenantLoad<T> { pub tenant: T, pub admitted: u128, pub refused: u128 } // units
```

There is no trait for the rule that turns a usage into a budget: there is one
rule, and the sources have no other to choose from. The split is that of
`FairShare`, and the bucket of a cap is `TokenBucket`; neither is a parameter.

## Conformance suites (`testing` feature)

For each trait, a public function that takes an implementation (or a
factory) and panics with a clear message when the implementation breaks
the contract of the trait. The default implementations run them in their
own tests. A project that writes its own storage, limiter or algorithm calls
the same functions. `Weights` has no suite: its return type already refuses
a weight of zero.

| Suite | Checks |
|---|---|
| `quantity` | Zero is neutral; `mul_ratio` rounds down and never exceeds the exact value; saturation |
| `timestamp` | Adding then measuring gives the duration back; order agrees with addition |
| `algorithm` | The share never exceeds `wants`; for one that respects the capacity, the shares of all claims add up to the capacity at most; reordering the claims moves a share by the rounding only (at most as many units as there are claims); pure |
| `group_algorithm` | One share per resource, never above the wants; on each resource the shares add up to the capacity at most; pure. It does not compare orders of the claims: one unit of a scarce resource can stand for many of another ([dimensions.md](dimensions.md), "In integers") |
| `lease_storage` (in `sonnette`, asynchronous) | A load gives exactly what was saved; it takes over, and an earlier owner cannot save any more, also without a change; a load with an older list is refused and changes nothing; a group is loaded as a whole; a save that was dropped is not written after a newer one |
| `fallback_policy` | The same arguments give the same limit; for a policy that the caller of the suite declares bounded, the limit is a `Rate` that is never above `wants` |
| `refresh_policy` | The next request is never before the last one; after a failure, the wait is never below the backoff that the caller of the suite declares, unless a resource was added; pure |
| `ring_key` | The key of each sample is the bytes that the caller of the suite writes down; equal identifiers have the same key |
| `local_limiter` | Over any interval, the admitted amount is at most the largest burst plus the integral of the rate; a rate of zero admits nothing; a refused call takes nothing; `next_available` is consistent with `try_acquire`; a time that goes back adds nothing |

## Later work

The API leaves room for these, and none is in v0.1:

- A `LocalLimiter` that follows measured latency: Bouncer's per-host
  admission by latency objectives, or Dynamo §6.5's feedback controller.
- For the machine limit ([machine-limit.md](machine-limit.md)): a budget that
  uses more of an overloaded machine than halving does, for example a
  proportional controller below 100 % and halving at 100 % (ATC'22 §4.1.2);
  several usages, each with its thresholds; an end to a limitation whose
  reports stopped; a guaranteed minimum or a maximum per tenant on a machine.
- A gauge limiter for work in flight (design.md:849-894), which needs a
  "done" call beside `try_acquire`.
- An estimator of `wants` from observed demand
  (adaptive_ratelimiter.go:129-156).
