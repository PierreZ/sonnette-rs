# Failover and learning mode

## By default the state lives in memory only

Source: design.md:538; ATC'22 §4.2.

The allocator writes nothing to a disk and copies nothing to a standby. A
Doorman server that wins the election starts with an empty state
(design.md:426-437; server.go:439-456). A GAC server keeps a state that is
computed from client requests and can be stopped and restarted without
impact (ATC'22 §4.2).

This is the default of sonnette: an `Allocator` value starts empty, and nothing
saves it. A program that wants its leases to survive a restart can bring a
storage: "Stored leases", below.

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
  later shares that start, and may have no learning mode left. One that is taken
  over from another allocator counts from that moment (`take_over`, below).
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
"Two lists at once".

`Allocator::give_up` and `Allocator::take_over` do this, with no storage: the old
owner gives the resource up and says nothing about its leases, and the new one takes
it over with no saved lease. Learning mode then counts from the call, and lasts as
long as configured but **at least one lease length**, also when the configuration has
a shorter one or none.

## Stored leases

Optional, and not in the papers (D33). Pierre asked for it on 2026-12-30. An allocator
that loads its leases can answer at once after a restart, without learning mode.

- `sonnette-core` saves nothing. It says what changes, as values
  (`Allocator::record_changes`, `take_changes`), and takes saved leases back
  (`take_over`).
- `sonnette` declares the storage that it needs, the trait `LeaseStorage` with an
  asynchronous `load` and `save`, and has the allocator that uses it,
  `StoredAllocator`. It brings no database and no runtime.
- The program implements the trait.

The unit of a load is one resource, or one DRF group. All its leases are then in
memory, because one share needs the wants of all of them (OQ-S63). Saves have only
what changed.

**While a resource is not loaded, the allocator gives no grant for it**, exactly as for
one that is not configured. It does not give back what the client has, as learning mode
does: that would be an answer from an allocator that does not own the resource. The
client keeps its lease until the expiry, and the other resources of the request are
answered as usual. No response waits for a load.

### What is saved

For each lease `has`, `wants`, `clients` ([tree.md](tree.md); 1 for a client) and the
lease length. For each resource, whether it is **complete**: its saved leases are then
all those that can be out.

| Change | When |
|---|---|
| `Set` | A lease is new, or `has`, `wants` or `clients` is not what was saved, or it lasts longer than what was saved |
| `Gone` | A lease expired or was released |
| `Cleared` | The resource was removed, or it starts with no lease: nothing that was saved counts any more, and it is not complete |
| `Learning` | It starts with leases, and is not complete |
| `Learned` | Its learning mode is over: it is complete |

**No time is saved** (OQ-S59), because the clock of the next allocator has another
origin. A load counts every lease from its own `now`: `expiry = now + lease length`.
This is safe. The lease was granted before `now`, so the client drops it before the new
allocator does, within the same drift bound as always (I2). The cost: the capacity of a
client that died is held for one more lease length.

So a refresh that changes nothing saves nothing. And the saved length is a bound: it may
be longer than the last grant, never shorter. In a tree the length of a grant can change
at every refresh, and most of these changes need no save.

### Save, then answer

A response leaves only after all the changes behind it are saved (OQ-S60). So a saved
lease always covers what a client was told, unless the storage says to answer anyway.

Requests that arrive together can be decided together, and saved in one call
(`on_requests`).

### When a save fails

The storage says what it means, at each save (OQ-S64, decided by Pierre):

| Outcome | What the allocator does |
|---|---|
| An error | **It does not answer.** For the client it is a lost response: it keeps its lease until the expiry, asks again, and then falls back |
| Answer anyway | It answers from memory. The changes stay unsaved, and go out with the next save |
| Not the owner of these resources | It stops serving them, and tries again for the others. It cannot answer anyway: the storage knows that another allocator hands out this capacity |

**The library never decides by itself to go on in memory.** The storage also has the
timeout: the allocator waits for as long as a save takes.

- Every change that is not saved is kept, the latest one per lease, and is saved before
  any later response. Otherwise the next request of the client could get the same grant,
  look like no change, and be answered with nothing saved.
- It can be unknown whether a save that failed was written. Both are safe. If a grant
  went up, too much is reserved. If it went down, this is the shrink window that any lost
  response opens (I3), and it ends with the lease.
- A future that is dropped in the middle of a save is a save that failed.

**What answering anyway risks**

1. *A restart before the changes are saved.* The saved leases are behind and the mark
   says complete, so the missing capacity can be granted a second time, for one lease
   length at most. A storage that cannot write cannot clear the mark either. To be safe,
   it says at the load that such a resource is not complete.
2. *A second owner.* An allocator that cannot reach the storage cannot see that it lost a
   resource. If another one has loaded it, both hand out its capacity for as long as the
   first one answers anyway. Only a bound in time protects.

### One owner per resource

Two allocators must never own the same resource, because each would hand out its capacity
(OQ-S62).

- **A load takes over.** The storage gives the resource a new **term**, a number that
  goes up, in the transaction that reads the leases. From then on a save with an earlier
  term fails.
- The earlier owner finds out at its next save, before it answers. It drops the resource,
  and goes on with the others. What it answered before was saved, so the new owner has
  loaded it.
- **An allocator checks its terms before every answer, also when there is nothing to save**,
  unless the program makes a check good for a while (below). An answer that changes nothing
  renews a lease that a new owner has already loaded, and counts from that load. The renewal can
  last longer than that count. So the allocator calls `save` with no change, and the storage
  only compares the terms.
- A save that failed or was dropped must never be written later, after a newer one.
- **The version of the list of allocators** goes with each load ([ring.md](ring.md), OQ-S58).
  The storage keeps the highest one and refuses a load with a lower one. An allocator that
  lost a resource does not load it again under the list with which it had loaded it.
  A program with one list never changes the version. If its allocator loses a resource and
  has to be the active one again, the program creates a new one, as after an election.

**What goes wrong without the check.** An earlier owner that is still asked goes on
renewing leases that did not change, and never finds out. The new owner frees them one
lease length after its load and grants their capacity to others. The capacity is then out
twice, for as long as the earlier owner is asked.

**What the check costs.** By default, every answer with a grant waits for one round trip to the
storage, also when nothing changed. That call reads one term for each resource that it answers
for (for a group, each of its resources), and writes nothing.

- One request at a time: 1 000 clients that refresh every 16 s are about 63 round trips
  per second.
- **In batches the round trips do not grow with the clients.** An allocator has one save
  at a time. Let the requests that arrive meanwhile wait, and pass all of them to the next
  `on_requests`. With a storage that answers in 5 ms there are then at most 200 round
  trips per second, for any number of clients.
- A client does not wait for this to admit work: it has its lease, and asks well before
  the end.

### A check that is good for a while

Optional (OQ-S74). With `StoredAllocator::with_check_validity(V)`, an answer whose leases did
not change leaves without a call to the storage for `V` after the last successful save that
named its resources. `V` is zero by default, and every answer is then checked, as above.

- `V` counts from the `now` of the call that saved, which is before the save was sent. So the
  terms were still good at that time or later.
- A change is always saved first. "Answer anyway" and a load are no checks.
- For a group, the check of each of its resources has to be good.

**The new owner pauses.** An earlier owner can now answer for up to `V` after a load. So after
its load the new owner grants nothing for `2V`, exactly as for a resource that is not loaded,
and only then serves it. `2V` and not `V`, because its clock may be the faster one. The leases,
and learning mode, count from the end of the pause: the earlier owner may have renewed them
until then.

**So two allocators never grant one resource at the same time.** This is what makes it safe for
a client that goes back and forth between them, as behind a load balancer. To only count the
leases for longer would not be enough: the earlier owner could still renew a grant that the new
one has just lowered, or a lease that was released at the new one.

**The allocators need not have the same `V`.** Each load brings the `V` of its caller. The
storage keeps the longest one of each resource, and returns it with the load. It never goes down
by itself, because the storage cannot know who still runs with the old one. To shorten the
pause, lower it in the storage once no allocator has the longer one. If the storage has lost its
data, nobody knows the `V` of the earlier owner, and the new one takes its own. Without a term
nobody is locked out, with or without a pause.

**What it costs.**

- After each restart and each move, no grant for `2V`: a client that has a lease keeps it, and a
  new client waits. The capacity of a client that died is held for `2V` longer.
- So `V` has to be short next to what is left of a lease when it is refreshed. With leases of 60 s
  that are refreshed every 16 s, a `V` of 2 s gives a pause of 4 s.
- An owner that lost a resource finds out up to `V` later. In a ring, a resource moves with
  a pause of `2V`.

**What it saves.** With a steady demand, one round trip per `V` for each set of resources that is
asked for, in place of one per answer or batch.

### Without learning mode

A resource skips learning mode only if all of this holds (OQ-S61):

- the load succeeded, and the resource is complete. For a group, all of its resources;
- the mark was saved after a learning mode under this storage. A crash in the middle of
  learning mode therefore learns again;
- no earlier allocator can still save or answer, by the terms.

In every other case it learns: the first start on an empty storage, a new resource, a
missing mark. `StoredAllocator::ignoring_marks` is for a program that has answered requests
without the storage for a while.

### How a resource starts

The storage says it, for each resource or group (OQ-S65, decided by Pierre):

| Outcome | What the allocator does |
|---|---|
| The leases, complete | It serves at once with the algorithm |
| The leases, not complete | It keeps them in the books, and learns |
| Empty, with a term | It learns with empty books. The data is lost, but the storage answers: earlier owners are locked out, and changes are saved from the first answer on |
| Empty, without a term | It learns with empty books, and saves nothing. The storage cannot be reached |
| Not yet, or an error | **It does not start**: no grant until a later load |

- **To start without data is never to start without learning mode.** It counts from the
  load and lasts one lease length at least, whatever the configuration says. If a saved
  lease is longer, that one counts. If leases were longer under an earlier configuration
  and are not in the storage, the program configures a longer learning mode: nobody else
  can know it.
- **Without a term nobody is locked out.** Learning mode does not protect against an
  earlier owner that still answers. Both hand out the capacity for as long as this lasts.
- **When the storage is back**, the allocator needs another load to get a term
  (`StoredAllocator::loads` names it). Another allocator may have granted leases in
  between, and what this one granted was not saved. So neither its memory nor the mark is
  trusted: the resource learns once more, from that load (OQ-S66).

## A node of a tree

An allocator that gets its capacity from a parent listens for one refresh
interval before it asks its parent, and gives no grant until it has a lease of its
own: [tree.md](tree.md), "Restarts". `Node` and `RingNode` keep their leases in memory
only. The same section says what a program does to store them.

## Clients that restart

A client that restarts has no lease. It asks with no `has` and gets a
normal grant, or zero in learning mode. If it comes back with the same
identifier, its new request replaces the old record in the store
(store.go:153-167).
