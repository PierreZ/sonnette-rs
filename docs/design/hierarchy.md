# Several allocators

The ring is built and simulated (#72, #73, #75), but for its example (#74).
The tree is built (#77, #78, #79), but for its simulation (#80).
Both together are built (`RingNode`), but for their simulation (#81).
This file compares them. The designs are in [ring.md](ring.md) and
[tree.md](tree.md).

One allocator handles every client of its resources. Doorman plans for
about 8,000 clients per server at one request per client every 8 s
(design.md:218). Past that, there are two ways to grow. The sources
disagree: Doorman builds a tree, DynamoDB a ring.

## Option A: a tree of allocators (Doorman)

Source: design.md:96-108, 204-220, 548-599, 620-623; server.go:228-324,
816-895; doorman.proto:73-107.

Clients talk to a leaf allocator. A leaf gets its own capacity from a
parent, with the same kind of lease, and so on down to the root, which
gets its capacity from the configuration (design.md:96-108).

The whole design is in [tree.md](tree.md). In short:

- A node asks its parent for the sum of the wants of its clients, per tenant,
  and says how many clients it speaks for.
- **A node never grants a lease that lasts longer than its own**
  (design.md:512, 622).
- The refresh interval halves at each level away from the root (design.md:623).
- The price is slower convergence, and **shortfall**: a parent can give a node
  less than it has already handed out (design.md:793).

## Option B: a ring of allocators (DynamoDB)

Source: ATC'22 §4.2.

The GAC servers form a hash ring of their own. Each server tracks one or
more token buckets, and can be stopped and restarted without impact.

The whole design is in [ring.md](ring.md). In short:

- A ring does not split one resource. It decides which allocator owns which
  resource, by consistent hashing with virtual nodes (Dynamo §4.2). The paper
  on DynamoDB does not say how its ring is used (OQ-S50).
- The program knows the list of allocators and carries the requests. Each
  process computes the owners from the list alone.
- When a resource moves, its new owner has no state for it and goes through
  learning mode ([failover.md](failover.md)). The clients keep their leases.
- The price is a time in which two processes have different lists. If it is
  longer than about a lease less a refresh interval, a capacity can be granted
  twice.

## The choice (OQ-S11)

They solve different problems, and they combine.

| Need | Answer |
|---|---|
| Many resources, each with a number of clients that one allocator can handle | A ring |
| One resource with more clients than one allocator can handle, or clients in several regions | A tree |

Both are built in the library, at Pierre's request of 2026-12-30.

## What the code already has

- For the tree: a capacity that can change at any time, a weight per claim, and
  grants that carry durations.
- For the ring: learning mode is per resource, and an entry without a grant
  leaves the lease of the client as it is. It can start for
  one resource at a time (`Allocator::take_over`).
