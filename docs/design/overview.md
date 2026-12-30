# Overview

## The problem

A service has a fixed capacity: so many writes per second, so many bytes per
second. Many tenants use it, and the work of each tenant arrives on many
machines. Each machine must decide alone, and fast, whether to admit one
more request. The decisions of all machines together must stay within the
capacity, share it fairly between tenants, and leave none of it unused
(design.md:13-18).

A limit enforced on each machine apart does not do this. It is too low when
the other machines are idle and too high when they are all busy
(design.md:46-48). DynamoDB met the same failure with limits enforced per
partition (ATC'22 §4).

## The model: capacity leases

sonnette is the design of Doorman and of DynamoDB's global admission control
(GAC), as a library.

```text
                 wants, has                       try_acquire
  +-----------+ <------------- +--------+ <----------------- work
  | Allocator |                | Client |
  +-----------+ -------------> +--------+ -----------------> admitted or not
   capacity      grant: capacity,          local limiter
   per resource  lease length,             (token bucket)
                 refresh interval
```

- A **resource** is one thing with a capacity, for example "writes per
  second on cluster A" (design.md:116-123).
- A **client** is one machine that admits work. It asks the allocator for
  capacity: it says how much it **wants** and how much it **has**
  (design.md:332-359).
- The **allocator** runs an algorithm over the wants of all clients and
  answers with a **grant**: a capacity that is valid for a limited time, a
  **lease** (design.md:106, 242-254).
- The client enforces the grant locally, with no further call: each request
  router of DynamoDB keeps a local token bucket (ATC'22 §4.2).
- The client asks again every **refresh interval**, which is much shorter
  than the lease (design.md:254, 384). A lease that is not refreshed
  expires, and the capacity returns to the allocator with no message at all
  (design.md:230).
- A client whose lease expired falls back to a configured behaviour:
  nothing, everything it wants, or a safe capacity (design.md:283-291).
- The allocator keeps its state in memory only. After a restart it learns
  the leases again from the clients (design.md:536-542; ATC'22 §4.2).

The details are in [lease-protocol.md](lease-protocol.md),
[algorithms.md](algorithms.md) and [failover.md](failover.md).

### Tenants

Doorman shares a resource between clients. It has no tenants. sonnette adds
one level: a resource is shared between **tenants**, and the share of a
tenant is shared between the clients that work for it. With a single tenant
the result is exactly Doorman's. This is the largest addition to the
sources and Pierre approved it: OQ-P4, and
[algorithms.md](algorithms.md), "Two levels".

## The crates

| Crate | Published | Content |
|---|---|---|
| `sonnette-core` | yes | The sans-IO core: state machines, traits, default implementations. No async, no clock, no network, no storage, no randomness |
| `sonnette` | yes | The library that a program depends on. It re-exports the core with ready-made defaults (OQ-P1), and has the examples and the allocator with stored leases |
| `sonnette-sim` | no | The simulation of the whole library under moonpool |

[api.md](api.md) has the types and the traits. Both published crates share
one version (OQ-P2).

## The rules of the core

1. **Sans-IO.** The core is a set of state machines. A method call gives it
   an input and the time, and it returns its outputs as values. It reads no
   clock and draws no random number.
2. **Deterministic.** The same calls give the same results. No `HashMap` or
   `HashSet`: their iteration order is random.
3. **Generic.** Identifiers, time and quantity are type parameters. Each
   point where projects differ is a trait with a default implementation.
4. **Traced.** Each public item names the source that it implements, or an
   entry of [deviations.md](deviations.md).

## In scope for v0.1

- One allocator for a set of resources, each with its own capacity,
  algorithm, lease length and refresh interval.
- The algorithms None, Static, FairShare and ProportionalShare, with
  weights.
- The lease protocol: request, grant, refresh, expiry, release.
- Learning mode after a restart. Or, as an option, leases in a storage that the
  program implements ([failover.md](failover.md), "Stored leases").
- The client: refresh timing, the three fallback modes, a token bucket.
- Several resources in one request, each one allocated independently, or
  together as a group with Dominant Resource Fairness
  ([dimensions.md](dimensions.md)).
- A limit for the machine under the quotas, from a percentage of usage that
  the program gives, and a report for a balancer
  ([machine-limit.md](machine-limit.md)). One call checks both.
- Several allocators, as a ring or as a tree
  ([hierarchy.md](hierarchy.md), [ring.md](ring.md), [tree.md](tree.md)).
- The simulation with its judges and its oracle.

## Out of scope for v0.1

| Not in v0.1 | Where it is described |
|---|---|
| Electing the active allocator, and telling clients where it is (design.md:293-330, 426-437) | [failover.md](failover.md): the program that embeds sonnette does this |
| A wire format and a transport | The requests and grants are plain Rust types. `serde` is an optional feature |
| A database for stored leases | The `LeaseStorage` trait says what is needed ([failover.md](failover.md)), and the program implements it |
| Gauge resources: a number of operations in flight, not a rate (design.md:73, 849-894) | OQ-S9 |
| Guessing `wants` from the observed load (adaptive_ratelimiter.go) | OQ-S10 |
| Guards based on latency (Dynamo §6.5, Bouncer) | [api.md](api.md), "Later work" |
| Measuring the usage of a machine, and moving work away from it | [machine-limit.md](machine-limit.md): the program does both |
| Stored leases in a node of a tree | [tree.md](tree.md), "Restarts": `Node` and `RingNode` keep theirs in memory, and learn again after a restart |
| Priorities (design.md:279) | No Doorman algorithm uses them. Weights cover the need |
| Matching resource names with globs (design.md:198) | D9 |
