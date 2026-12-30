# Design of sonnette

sonnette is a Rust library for global admission control with capacity
leases: a central allocator splits a fixed capacity between tenants whose
work arrives on many machines, by handing out time-limited leases that each
machine enforces locally.

Read in this order:

| File | Content |
|---|---|
| [overview.md](overview.md) | The problem, the lease model, the crates, what v0.1 has and does not have |
| [sources.md](sources.md) | What each source contributes, and how citations are written |
| [lease-protocol.md](lease-protocol.md) | Requests, grants, time, refresh, expiry, fallback, the local limiter |
| [algorithms.md](algorithms.md) | None, Static, FairShare, ProportionalShare, the tenant level, convergence |
| [failover.md](failover.md) | In-memory state, learning mode, which allocator is active, stored leases |
| [api.md](api.md) | The crates, the types, the traits and their conformance suites |
| [invariants.md](invariants.md) | The properties that the simulation checks |
| [simulation.md](simulation.md) | The moonpool simulation: system, workloads, faults, judges |
| [hierarchy.md](hierarchy.md) | A tree or a ring of allocators: when to use which. Both are built |
| [tree.md](tree.md) | The tree in detail: an allocator whose capacity is a lease. `Node` does it |
| [ring.md](ring.md) | The ring in detail: which allocator owns a resource, and what happens when it moves. |
| [machine-limit.md](machine-limit.md) | A limit for the machine under the tenants' quotas, from a usage percentage |
| [dimensions.md](dimensions.md) | Several resources per tenant, and DRF |
| [paper-review.md](paper-review.md) | A review of the code against the sources, in both directions, with its findings |
| [deviations.md](deviations.md) | Where sonnette departs from a source, and why |
| [open-questions.md](open-questions.md) | Questions that Pierre answered, decisions taken here, and where the brief and the sources differ |

The sources are the specification. Each mechanism in these files cites its
source, or an entry of deviations.md or open-questions.md.
