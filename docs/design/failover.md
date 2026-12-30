# Failover and learning mode

## The state lives in memory only

Source: design.md:538; ATC'22 §4.2.

The allocator writes nothing to a disk and copies nothing to a standby. A
Doorman server that wins the election starts with an empty state
(design.md:426-437; server.go:439-456). A GAC server keeps a state that is
computed from client requests and can be stopped and restarted without
impact (ATC'22 §4.2).

This is fixed for sonnette: an `Allocator` value starts empty, and the
library has no way to save or load it.

## The problem after a restart

A new allocator does not know which leases are out. If it ran its algorithm
at once, it would hand out the whole capacity a second time, while the
clients of the old allocator still hold their leases. It "cannot safely
give out capacities until it has rebuilt its internal state"
(design.md:538).

Every client must ask again within its refresh interval, and each request
says what the client has. So the allocator can rebuild its state by
listening.

## Learning mode

Source: design.md:536-542; algorithm.go:295-302; resource.go:100-113,
142-166; server.go:169-180.

A resource is in learning mode from the start of the allocator until the
learning mode duration has passed.

While a resource is in learning mode, for each request:

- The allocator **gives back what the client says it has**: the grant is
  the `has` of the request (algorithm.go:297-302).
- A request with no `has` gets a grant of **zero**. This is a new client,
  or a client whose lease expired. "Unfortunately the only way the server
  can deal with this is handing out a capacity of zero" (design.md:540).
- The allocator records the grant and the `wants` in its store, with a
  normal lease length and refresh interval (design.md:540).
- The algorithm does not run and the capacity is not looked at.

So learning mode grants nothing new. A client can only keep, or lower by
asking again later, what it already held.

### How long

Source: resource.go:142-166; server.go:174-180; doorman.proto:157-165.

The duration is the lease length of the resource, unless the configuration
gives another one. One lease length is enough because after that time every
lease of the old allocator was either reported by its client or has
expired (resource.go:149-152).

- The duration counts from the start of the allocator, not from the first
  request for the resource (server.go:179). A resource that is configured
  later shares that start, and may have no learning mode left.
- The last instant is included, because a lease is still valid at its expiry
  (D17).
- The end is fixed when the resource is added. A new configuration does not
  move it (resource.go:115-125, 142-166).
- A duration of zero means no learning mode at all (server.go:172-177).
- A shorter duration is allowed for those who trust every client to refresh
  in time; a longer one is allowed and useless (doorman.proto:157-165).

The brief says "one maximum lease duration". This is Doorman's default; the
duration can be configured (OQ-S2).

With the clock rule of [lease-protocol.md](lease-protocol.md) the argument
holds with clocks that drift: a client stops using a lease of the old
allocator before one lease length has passed on the new allocator's clock,
as long as the drift stays within `max_clock_drift`.

### Leaving learning mode

Nothing special happens. The next request for the resource runs the
algorithm on the store as it is (resource.go:108-112).

The store can then hold more than the capacity: learning mode does not
check the sum of the claims (server_test.go:339-383 shows it). The
allocator then grants nothing new until enough leases have shrunk or
expired, because "available" is zero or less
([algorithms.md](algorithms.md), "The contract"). The books are at most the
capacity once every client has asked one time. The shares are right again
after two refresh rounds, because the allocator already knows the wants. A
client that it did not hear in learning mode adds the usual third round.

### What a restart costs

- For one learning mode duration, no client can get more than it had, and
  new clients get nothing: a grant of zero is a valid lease, so the
  fallback mode of the client does not apply to it.
- Nothing is over-committed by the restart itself.

## Which allocator is active

Doorman elects a master among several server tasks and tells clients where
it is (design.md:216, 293-330, 426-437; server.go:437-482). The core has no
election and no discovery (D12). The program that embeds sonnette does
both, and has two duties:

1. **At most one allocator for a resource hands out grants at a time.** Two
   active allocators would each hand out the whole capacity.
2. **A new allocator is a new value.** When a process becomes the active
   allocator, it creates a new `Allocator` with the current time, which
   starts learning mode. It must not reuse a value from an earlier term:
   Doorman drops the whole state on losing and on winning
   (server.go:444-452).

A client that gets no answer keeps its lease until it expires and then
falls back. It needs no special handling for a change of allocator: its
next request to the new one carries its `has`.

## A resource that moves in a ring

With several allocators in a ring, the new owner of a resource does for this
resource what a new allocator does for all: empty books, and learning mode from
that moment, for at least one lease length. The first duty above then holds per
resource, and lists that differ can break it for a while: [ring.md](ring.md),
"Two lists at once". Planned, not built yet.

## A node of a tree

An allocator that gets its capacity from a parent listens for one refresh
interval before it asks its parent, and gives no grant until it has a lease of its
own: [tree.md](tree.md), "Restarts". Planned, not built yet.

## Clients that restart

A client that restarts has no lease. It asks with no `has` and gets a
normal grant, or zero in learning mode. If it comes back with the same
identifier, its new request replaces the old record in the store
(store.go:153-167).
