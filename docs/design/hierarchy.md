# Several allocators

Not in v0.1. This file records what the sources describe, so that v0.1
does not close the door.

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

- A non-root allocator is a client of its parent. It asks for the sum of
  the wants of its clients and says how many clients it speaks for
  (server.go:228-256; doorman.proto:73-83).
- The parent counts it as that many "subclients", so a leaf with many
  clients gets a larger equal share (algorithm.go:112-126).
- **A child never grants a lease that lasts longer than its own**
  (design.md:512, 622). So when the child's lease expires, every lease
  below it has expired too.
- A child whose lease from the parent expired has a capacity of zero
  (resource.go:62-70; design.md:530).
- The refresh interval is halved at each level up the tree, so that changes
  travel fast enough (design.md:623, 681-715).
- The price is **shortfall**: a parent can give a child less than the child
  has already handed out. For up to one refresh interval the tree has more
  capacity out than it has. Doorman's simulation of a three-level tree saw
  a worst case of 106.05 % of the capacity (design.md:789-805).

The Go code implements two levels with one priority band and leaves parts
open (server.go:245 and 248 are `TODO`s).

What it needs from sonnette-core: an allocator whose capacity is itself a
lease (it can shrink or expire), a weight per claim, and a lease length
that is capped by the allocator's own lease. The first two exist in v0.1
(a capacity can change at any time; weights). The third is a small
addition.

## Option B: a ring of allocators (DynamoDB)

Source: ATC'22 §4.2.

The GAC servers form a hash ring of their own. Each server tracks one or
more token buckets, and can be stopped and restarted without impact. The
paper does not say how the ring is used. The usual reading is that the ring
assigns each bucket (each table) to a server, so that the load of many
tables spreads over many servers. That reading is **not confirmed** by the
text.

Under that reading a ring does not split one resource between servers. It
decides which allocator owns which resource. That needs nothing from
sonnette-core: the program hashes the resource to an allocator and sends
the request there. When a resource moves to another server, the new owner
starts with no state for it and must go through learning mode
([failover.md](failover.md)).

## The choice (OQ-S11)

They solve different problems, and they combine.

| Need | Answer |
|---|---|
| Many resources, each with a number of clients that one allocator can handle | A ring, built by the program outside the library |
| One resource with more clients than one allocator can handle, or clients in several regions | A tree, built in the library |

v0.1 has one allocator. A ring can be built on v0.1 as it is. The tree
comes later and is the only one of the two that changes the library.

## What v0.1 keeps open

- `Allocator` takes a time and a capacity per resource from outside, so a
  later "child" mode can feed it the capacity of a lease.
- A claim has a weight, which is what a child needs to count for many
  clients.
- Grants carry durations, so a child can cap them by what is left of its
  own lease.
- Learning mode is per resource and starts when the `Allocator` value is
  created; a later change can start it per resource when a ring moves a
  resource.
