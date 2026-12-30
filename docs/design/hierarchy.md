# Several allocators

Planned for v0.1, not built yet: the ring in issues #71 to #75, the tree in
#76 to #80, both together in #81. This file compares them. The design of the
tree is in [tree.md](tree.md); the one of the ring comes in #71.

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
more token buckets, and can be stopped and restarted without impact. The
paper does not say how the ring is used. The usual reading is that the ring
assigns each bucket (each table) to a server, so that the load of many
tables spreads over many servers. That reading is **not confirmed** by the
text.

Under that reading a ring does not split one resource between servers. It
decides which allocator owns which resource. The program knows the list of
allocators and carries the requests; the library says who owns a resource,
and moves it when the list changes. When a resource moves to another server,
the new owner starts with no state for it and must go through learning mode
([failover.md](failover.md)).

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
- Learning mode is per resource and starts when the `Allocator` value is
  created; a later change can start it per resource when a ring moves a
  resource.
