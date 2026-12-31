# A ring of allocators

Built: which allocator owns a resource (`Ring`, #72), the client of several
allocators (`RingClient`, #73), the simulation of both (#75,
[simulation.md](simulation.md)), and an example (#74),
`crates/sonnette/examples/ring.rs`. This file is the design of all of it.

A ring spreads **many resources** over many allocators. It never splits one
resource: each resource has one owner. One resource with too many clients for one
allocator needs a tree ([tree.md](tree.md), [hierarchy.md](hierarchy.md)).

Sources: ATC'22 §4.2 for a ring of allocators; Dynamo (SOSP'07) §4.1, §4.2, §4.8
and §6.2 for how a ring works. ATC'22 says that the GAC servers are
part of a hash ring of their own, that each one tracks one or more token buckets,
and that one can restart without impact. It does not say which server has
which bucket. So the mapping follows Dynamo, the earlier system of the same
company (OQ-S50).

## The rules in short

1. The program gives every allocator and every client the same list of
   allocators, with a version number.
2. Each process computes the owner of a resource from its list alone.
3. An allocator grants only what it owns by its own list. For the rest it gives no
   grant.
4. A client asks the owner by its own list.
5. A new owner starts with empty books, in learning mode, for at least one lease
   length. The old one forgets the resource.
6. A client keeps its lease when a resource moves, and tells the new owner what it
   has. It sends no release to the old one.
7. Everything else is as for one allocator, for each resource apart.

## Which allocator owns a resource

Source: Dynamo §4.1, §4.2.

```text
position = MD5(bytes), read as a number of 128 bits, the first byte highest

token i of an allocator    MD5(ring key of the allocator, then i in 4 bytes, highest first)
position of a resource     MD5(ring key of the resource)

owner = the allocator of the first token at or after the position of the resource,
        and past the highest token the lowest one
```

- An allocator has **256 tokens for each unit of its weight**, `i` from 0. These are
  the virtual nodes of Dynamo §4.2.
- **Weights.** §4.2 gives a larger machine more virtual nodes. The weight of an
  allocator is a whole number from 1 to 65 535. A higher weight only adds tokens,
  so only resources that this allocator gains move. An allocator that is in the list
  twice counts once, with its highest weight (OQ-S67).
- If two allocators have a token at the same position, the lower identifier has it.
  The order of the list never matters.
- An empty list has no owner for anything.

Dynamo's nodes draw their tokens at random and tell each other (§4.8.1). Here a
token is computed, so that the list alone gives the ring and nothing has to be
agreed on (D30). Only the first allocator is used, not the next ones as replicas
(D31).

### The hash, and the ring key of an identifier

Every process must find the same owner, on every machine, in every version of
sonnette and of Rust. `std::hash::Hash` promises none of that. So:

- **The hash is MD5**, as in Dynamo §4.1. It has published test vectors (RFC 1321),
  and it is short enough to write in the core without a dependency. It protects
  nothing here: somebody who picks the names of resources can put many on one
  allocator, as with any public hash.
- **An identifier gives its own bytes**, through a small trait:

  ```rust
  pub trait RingKey { fn ring_key(&self) -> impl AsRef<[u8]>; }
  ```

  It is implemented for strings (their UTF-8 bytes) and for integers of a fixed
  size (highest byte first), not for `usize`. The program writes it for its own
  types. Changing it moves resources, as changing the list does, and all processes
  must change together.
- Two resources with the same bytes have the same owner. That is always safe.
- The hash, the number of tokens and the bytes above are fixed. Changing one of them
  is a breaking change of `sonnette-core`.

### Groups (DRF)

All resources of a group must be with one allocator, because one decision needs the
books of all of them ([dimensions.md](dimensions.md), "In the allocator"). **They
must have the same ring key** (OQ-S52). With the resource `("cluster-a", "writes")`
the key is `cluster-a`.

A client does not know the groups, and with this rule it does not need to. The other
way is to take the name of the first member as the key. Every client would then
have to know the groups, and a new member could move the whole group.

The library cannot check it: neither the ring nor the allocator knows both. An
allocator that owns a part of a group only would share as if the group were
smaller. The documentation says so.

### How even it is

The part of the hash space that one allocator owns, compared with the mean, for
allocators of the same weight. Lists of made-up names, 256 tokens each:

| Allocators | Largest, median of the lists | Largest of all | Smallest of all |
|---|---|---|---|
| 2 | 1.03 | 1.11 | 0.89 |
| 3 | 1.05 | 1.13 | 0.86 |
| 10 | 1.09 | 1.20 | 0.81 |
| 30 | 1.14 | 1.20 | 0.82 |
| 100 | 1.16 | 1.23 | 0.77 |

With 64 tokens the largest was 1.64 times the mean, and with one token 9.4 times.
More tokens cost memory and time when the ring is built: 100 allocators are 25 600
tokens of 32 bytes. So the bound that the tests check is **between 0.7 and 1.3 times
the mean, for up to 100 allocators of the same weight**, on lists that are in the test. It is
measured, not proved: a hash gives no certain bound.

This counts resources, not load. A few resources add their own luck: ten resources
on three allocators are mostly not 3, 3 and 4. And one very busy resource stays on one
allocator, whatever the ring does.

Dynamo's later strategies cut the hash space into equal parts and share them out
(§6.2, strategies 2 and 3). Strategy 3 is more even. But who has which part then
depends on the earlier lists, and the nodes must coordinate. It solves problems of
data on disks, and an allocator has none (OQ-S51).

### What moves

Source: Dynamo §4.2.

When an allocator joins, the only resources that move go to it. When one leaves, only
its own move. It takes from all the others, or gives to all of them. With 20 000
resources: 3 allocators and one more, 26 % moved (1/4 would be exact); 10 and one
more, 9.5 % (1/11).

The first test vectors, with the names as strings and the weight 1 (the others are in
`crates/sonnette-core/src/ring/tests.rs`):

| Resource | a1, a2, a3 | with a4 | without a2 |
|---|---|---|---|
| `orders` | a2 | a2 | a3 |
| `users` | a2 | **a4** | a1 |
| `events` | a1 | a1 | a1 |
| `images` | a2 | a2 | a3 |
| `logs` | a2 | a2 | a3 |
| `billing` | a2 | a2 | a3 |
| `search` | a2 | a2 | a3 |
| `carts` | a1 | **a4** | a1 |

They also show the luck of few resources: `a2` has 36 % of the hash space and six of
the eight, and `a3` has 32 % and none.

## The list

The library takes the list from the program: the allocators, their weights, and a
version. It has no membership protocol, no failure detector and no transport (D12).
Dynamo does it with gossip and an administrator who adds and removes nodes (§4.8.1).

- **The version is a number that goes up by exactly one with each new list.** A process ignores a
  list whose version is not above the one it has, because lists can arrive late or
  in the wrong order.
- **One version is one list.** Two lists with the same version would never be
  brought together: this is an error of the program that the library cannot see.
- **Every process may skip versions, and an allocator notices it** (OQ-S71). A list that
  it missed can have given one of its resources to another allocator for a while. If the
  next list gives it back, both lists that this allocator knows name it as the owner, and
  its books are out of date. So when the version goes up by more than one, `Ring::moves`
  puts each resource that the allocator owns by both lists in `given_up` and in `gained`.
  The program gives up first and takes over after that, as for any move, so the resource
  starts again: empty books and learning mode, or a load from the storage.
- **Versions with gaps are safe, and cost a learning mode.** With a revision that the
  program shares with other data, every new list looks like one after a missed list. All
  resources of all allocators then start again, and new clients wait for one lease length.
  Count the lists apart to avoid it.
- **A client that skips a list needs nothing special.** It keeps its leases in any case.
- **A process has a list before it starts.** An allocator that restarts must not go
  back to an old list from its own disk without asking for the current one.

What the program has to decide:

- **When an allocator is out.** Dynamo does not take a node out for a short outage
  (§4.8.1). The same is right here: an allocator that comes back within the lease
  does less harm than a list that changes twice. While it is away its clients keep
  their leases, then fall back.
- **Two processes for one allocator.** If a new process takes over the identifier of
  an allocator, the old one must have stopped, as for one allocator alone
  ([failover.md](failover.md), "Which allocator is active").

## A resource moves

### The old owner

When its list says that a resource has left, the allocator forgets it, with its
leases. From then on it gives no grant for it. If the resource comes back with a
later list, it is new: empty books and learning mode. Another allocator may have
granted in between.

### The new owner

It adds the resource with its configuration, empty books, and **learning mode counted
from this moment**, for the learning mode duration of the configuration and at least
one lease length ([failover.md](failover.md)). `Allocator::take_over` does this. For the resource it
is the restart of an allocator: clients get back what they say they have, and new
clients get zero.

So the program must have the configuration of every resource on every allocator that
could own it, and pass it to the call. The configurations must be the same.

There is no type for the allocator's side. With a new list, the program calls
`Ring::moves`, then `give_up` for what is given up and `take_over` for what is gained,
with no saved lease. An allocator that starts owns nothing, and gains the resources of
which it is the owner.

Shares are right again two rounds after learning mode ends, three if a client was not
heard during it, as after a restart.

### The client

A client uses resources on several allocators. Source: ATC'22 §4.2 for a router with
a local bucket for each table; the rest is the client of
[lease-protocol.md](lease-protocol.md), once per allocator (D32).

- **For each allocator** that owns something it uses: one request at a time, which
  lists all resources of that allocator, one refresh timer, one count of failures and
  one wait after them. A slow or dead allocator does not delay the others.
- **For the whole client**: the identifier, the leases, the limiters, and **one
  counter for `seq`**. A number is then used once, whatever allocator it went to, and a
  response is matched by its `seq` alone, as today. With a counter per allocator, one
  that leaves the list and comes back would start from the first number again, and a
  late answer from before could be taken for a new one (OQ-S26, OQ-S57).
- `try_acquire` does not know about allocators. `try_acquire_all` works over
  resources with different owners.
- `poll` returns one request and its allocator. The program calls it until there is
  none. `next_poll` is the earliest of all timers.

When a new list changes the owner of a resource:

1. The lease, the limiter and the wants stay. Work goes on.
2. The resource is new for the new owner, so the client asks **at once** (the first row
   of "When the client asks"), or as soon as the request that it already has out there is
   answered or has failed. That the old owner was failing does not delay it. `has` is the
   capacity of the lease that it holds, whoever granted it.
3. An answer from the old owner that is still on its way is ignored for this resource.
4. **No release goes to the old owner** (OQ-S55). If that one has the old list still, it
   would give the capacity to somebody else at once, while the client goes on using it.
   In a prototype this put up to 180 % of the capacity out.
5. An allocator that owns nothing more for this client is forgotten, with its timer.

A release after `remove` goes to the owner by the client's list.

In a tree, a machine that changes its leaf must not take its lease along (OQ-S38).
There both leaves go on granting, each from its own capacity. Here the old owner
stops, and the capacity is the same one.

### A request for something that the allocator does not own

No grant for that entry, and the other entries are answered as usual. This is what
happens with any resource that is not configured (D9). The response does not say why
(OQ-S54): the client keeps its lease until the end, asks again after the refresh
interval of the lease that it holds, 5 s at least, and then falls back. It does not look for another
allocator by itself.

This also happens when the client has the new list before the new owner. The next
request finds it.

The messages do not carry the version of the list. A program that wants to notice an
old list sooner puts the version beside the message, in its own envelope, and fetches
the list when it sees a higher one. Nothing below depends on it.

## Two lists at once

The processes do not get a new list at the same time. This is the only new danger of a
ring: **two allocators that both think they own a resource**.

### What protects

- **The list of the allocators.** Once the old owner has the new list, it grants
  nothing.
- **The lists of the clients.** Clients with the new list do not ask the old owner. So
  even an old owner that never gets the list, because the network cut it off, can do no
  more harm once all clients have it. One of the two is enough.
- **The end of the leases.** Whatever the old owner granted ends within one `L`.
- **Learning mode.** The new owner hands out nothing new while leases of the old one
  that it has not heard of can be out.

What does not protect: the version. It orders the lists in one process, and it does not
stop an allocator that has not seen the new one.

### The safe case

Let `W` be the time between the first process that has the new list and the last one,
allocators and clients. If everybody had the list before, and

```text
W ≤ (L × (1 − ρ)/(1 + ρ) − R − max(R, floor)) / (1 + ρ)
```

then **moving a resource puts nothing out twice, and no client loses its lease**, in a
calm run. The right side, with `ρ` = 5 % and a floor of 5 s:

| `L` | `R` | `W` at most |
|---|---|---|
| 60 s | 10 s | 32 s |
| 60 s | 16 s | 21 s |
| 60 s | 20 s | 13 s |
| 120 s | 30 s | 46 s |

Why:

1. A client's last lease from the old owner was granted at most `R` before the client
   got the new list. The old owner counts it for `L`. So before `W` is over, it does not
   give this capacity to anybody else.
2. The client reaches the new owner within `W` and one refresh interval, before its lease ends
   and before learning mode does. So the new owner knows every lease when it starts to
   use its algorithm.

**The second `R` is for a new owner that answers and has no list yet, or an old one.** It
gives no grant. The client still holds its lease, so it waits for the refresh interval of
that one before it asks again (OQ-S72). It waits only 5 s if something else that it asks
of the same owner has no lease, but the bound cannot count on that. An owner that does
not run yet does not answer at all. The wait is then the request timeout and the backoff, which grows: 6 s the first
time, and up to 8.7 s after half a minute. That is the longer one only when `R` is
short. In both cases what helps is **the list at the new owner before the clients get
it**.

An allocator that missed the list before is outside of this rule. It starts again all that
it owns when it gets this one ("The list"), as after a restart.

It is a rule for the program, which knows how fast its lists travel. Lost messages use
up the same time. Shrink windows (I3) are there as before, and learning mode can make
one longer: a client that did not hear that it was lowered claims the old capacity, and
gets it back. This is the same after a restart.

### Beyond it

**When the lists differ for longer, the capacity can be granted twice.**

- **How much.** What is out for a resource is at most the sum of the books of the
  allocators that granted some of it during the last `L`, plus the shrink windows. Two
  owners that both run the algorithm: twice the capacity. In general, once per allocator
  that thinks it is the owner.
- **From when.** Not before the first lease of a client that moved ends in the books of
  the old owner, or before learning mode ends at the new one.
- **Until when.** Let `T` be the time when all **allocators** have the new list, or all
  **clients**, whichever is first. After `T + L` everything that is out was granted by
  the owner. If neither happens, there is no end.
- **When the books are right.** They can hold more than the capacity from learning mode
  on, until one `L` after its end, as after a restart.

**If the old owner can be late but the clients too**, a longer learning mode helps. With
the learning mode duration at `L + D × (1 + ρ)` and an old owner that stops at most `D`
after the new one starts, the new owner hands out nothing before the last lease of the
old one has ended. This is the configured duration that Doorman has already
(doorman.proto:157-165). It costs the same longer time at every restart, so the default
stays `L`. It does not help when `D` is longer than about `L − R`: the old owner then
gives away the capacity of the clients that left it.

**What the program can do**

- Give the list to the allocators first, then to the clients. A client that is late costs
  nothing for as long as its lease lasts.
- When an allocator is taken out on purpose, stop it only after it has the new list, or
  stop it first. Both are safe.
- **An allocator that cannot learn the current list must stop.** One that is cut off from
  the source of the lists, and not from its clients, is the case without an end. The
  library cannot see it, because it knows neither the source nor how old a list may be.

### Checked

A prototype with one resource of capacity 1 000, 8 clients whose wants change at random,
`L` = 60 s, `R` = 10 s, clocks that are up to 5 % wrong, and answers without delay so
that there are no shrink windows. The largest value that was out, and the runs in which
it was above the capacity:

| Case | Largest | Runs above |
|---|---|---|
| Everybody within `W` = 10, 20, 37, 45 or 55 s | 100 % | 0 of 3 500 |
| Everybody within 70 s | 135 % | 23 of 700 |
| Everybody within 120 s | 185 % | 192 of 700 |
| Old owner never stops, clients within 20 s | 100 % | 0 of 300 |
| Old owner never stops, clients within 100 s | 195 % | 265 of 300 |
| Old owner 40 s late, clients within 150 s | 190 % | 263 of 300 |
| The same, learning mode `L + D` | 100 % | 0 of 300 |
| Old owner 100 s late, clients within 150 s, learning mode `L + D` | 168 % | 199 of 300 |
| Old owner stops first, **no** learning mode | 176 % | 277 of 300 |
| Old owner stops first, clients send it a release when they move | 155 % | 81 of 300 |

In no run did a lease of the old owner live longer than the bound of "Until when". With
learning mode and no release, the first time that anything was out twice was 52 s after the
first process had the list. No client lost its lease with `W` = 37 s (500
runs); with 45 s it happened in 4 runs of 500, and with 55 s in 53.

The library itself is tested the same way, in `crates/sonnette/tests/ring/`: any lists
at any time, with and without a storage, lost and late messages. 4 000 runs of each
property held, among them the bound of "The safe case", also with the three other pairs
of `L` and `R` of its table.

An earlier version of this file had the floor of 5 s in place of the second `R`, and so 27 s
for `L` = 60 s and `R` = 20 s. With that bound the property failed after 169 runs: the
new owner got the list after 19 s, and clients that had asked it before that came back
only after their 20 s. With `R` = 10 s the old bound of 37 s held in 4 000 runs, but nothing
guarantees it.

The simulation ([simulation.md](simulation.md)) has lists that travel at any speed, also
to allocators that crash, start late or never hear of it. It found the missed list
of "The list": an allocator that had missed one put a capacity out twice. Allocators now
jump over lists there and in the tests of the library, and `Ring::moves` notices it.

## With stored leases

A program can bring a storage ([failover.md](failover.md), "Stored leases"). With it the window closes:

- The new owner **loads** the resource. This takes it over: a later save by the old owner fails,
  and the old owner checks before each answer. If a check is good for a time `V`, the new owner
  grants nothing for `2V` after the load ([failover.md](failover.md), "A check that is good for
  a while"). What it answered before was saved, so the new owner has it. Complete books need no
  learning mode.
- The old owner needs no new list to stop. Its next save tells it.
- An outcome of the storage that lets an allocator answer without a save, or start without
  a term, opens the window again. The rules above then apply.

**The storage must know the version of the list** (OQ-S58). Two allocators with different
lists would otherwise take the resource from each other at every load, and the last one to
load could be the one with the old list. So:

- An allocator loads with the version of its list. The storage keeps the highest one per
  resource or group, and **refuses a load with a lower version**: the allocator does not
  start the resource, and waits for a newer list.
- With the same version it is the same allocator after a restart, and the load takes over.
- An allocator that finds out that it lost a resource does not load it again with the same
  list.

The program without a ring has one list, with a version that never changes.

With a new list, the program calls on a `StoredAllocator`, in this order:
`give_up` for what is given up; `set_list_version`; `set_resource` for what is gained;
then the loads that are due. A resource that was given up can be loaded with a higher
version only, so after a missed list the other order would leave it out. **What an allocator gives up, it forgets with its
configuration.** Otherwise the resource would be due for a load under any later list,
also one that names another owner, and with the same version this load would take the
resource from that owner.

## Examples

Capacity 120, `L` = 60 s, `R` = 10 s, no delay. A client uses a lease for 54 s.
Times in seconds.

### An allocator joins

`users` moves from a2 to a4. x and y have 60 each.

| Time | What happens | x | y | Out |
|---|---|---|---|---|
| 0 | a4 has the new list. It owns `users`, and learns until 60 | 60 | 60 | 120 |
| 4 | x has the list. It asks a4 at once, `has` 60, and gets 60 | 60 | 60 | 120 |
| 6 | y asks a2, which has the old list: 60 | 60 | 60 | 120 |
| 9 | a2 has the list. It forgets `users` | 60 | 60 | 120 |
| 16 | y asks a2: no grant. It would ask again at 26. Its lease ends at 60 | 60 | 60 | 120 |
| 23 | y has the list. It asks a4 at once, `has` 60, and gets 60 | 60 | 60 | 120 |
| 60 | Learning mode ends. From now on a4 runs the algorithm | 60 | 60 | 120 |

a2 would have counted the last lease of x until about 56, so it gave nothing away.

### An allocator leaves

The program takes a2 out and leaves it running until it has the list. Each of its resources
goes to a1 or a3, as in the table of "What moves", and each goes through the steps above.
The other resources of a1 and a3 do not notice.

### An allocator crashes

a2 dies at 0. It answered x at −8 and y at −1.

| Time | What happens |
|---|---|
| 2, 9 | x and y ask a2. Each request fails after 5 s, and is tried again after 1 s, then 1.3 s |
| 20 | The program decides that a2 is out. Every process has the new list by 22 |
| 20 | a1 owns `users`, and learns until 80 |
| 21, 22 | x and y ask a1 at once and get back their 60. The leases would have ended at 46 and 53 |
| 30 | A new client z asks a1. It gets zero until learning mode ends |
| 80 | Learning mode ends. All three have their share after two more rounds |

If a2 had come back at 20 under the old list, it would have learned from 20 to 80, and
no resource would have moved: the same cost, and no second list.

If the program is wrong and a2 lives, cut off from the program, the next example shows
what can happen.

### Two clients with different lists

`users` moves from a2 to a4, and a2 never gets the list. x and y have 60 each, and y now
wants 120.

| Time | What happens | x | y | Out |
|---|---|---|---|---|
| −4 | a2 grants x its last 60, and counts it until 56 | 60 | 60 | 120 |
| 0 | a4 and x have the new list. a4 gives x its 60 back | 60 | 60 | 120 |
| 7, 17, … 47 | y asks a2. Nothing is free: 60 | 60 | 60 | 120 |
| 57 | y asks a2, which has just freed the lease of x: 120 | 60 | 120 | **180** |
| 80 | y has the new list, and asks a4, `has` 120. Learning mode is over, x has 60: y gets 60 | 60 | 60 | 120 |

With the list at y before 57, nothing would have been out twice. Without a list at y or at
a2, there is no end: y keeps its 120, and a4 gives the whole capacity to those that ask it.

## What it costs

A client sends one request per allocator that owns something it uses. With 8 000 clients
and resources spread evenly:

| Resources per client | Allocators | Requests per client and round | Requests per allocator and round | Entries in each |
|---|---|---|---|---|
| 10 | 1 | 1 | 8 000 | 10 |
| 10 | 4 | 3.8 | 7 549 | 2.6 |
| 10 | 10 | 6.5 | 5 211 | 1.5 |
| 100 | 10 | 10 | 8 000 | 10 |

So a ring spreads the entries and the leases, and it spreads the messages only when each
client uses few resources. The work of an allocator grows with the entries, because each one
runs the algorithm.

## With a tree

The two combine: the ring picks the **root** of each resource, and the leaves below
share that resource out. A leaf asks several roots, as a client does here, with `clients`
in its entries. It is a `RingNode`. A node that is lower in the tree has one parent and
stays a `Node`. When a resource moves to another root:

- The leaf keeps its lease and says to the new root what it has. The new root learns, and
  gives it back. The machines below notice nothing.
- A leaf that is itself listening after a restart ([tree.md](tree.md), "Restarts") asks the new
  root when it has listened.
- The leaf keeps the later end of its two leases (D24). The new root counts its own grant
  for at least as long, because it was made later with the same lease length.

It needs nothing that is not in the two designs. A resource of a tree has the same nodes
below it before and after, so only its root is chosen by the ring.

**The machines need the list to travel a little faster.** A leaf that has not reached the
new root yet has a lease that gets shorter, and so have the machines below. To keep theirs,
they must ask the leaf once more after it has renewed its own, before theirs ends, and they
ask every 5 s at the shortest. So "The safe case" holds for the machines with

```text
W ≤ (L × (1 − ρ)/(1 + ρ) − R − max(R, floor) − x) / (1 + ρ)
x = floor × (1 + ρ)/(1 − ρ)    for one level of leaves
```

with `R` of the roots. With `L` = 60 s and `R` = 10 s this is 27 s, in place of 32 s. With
one more level below, `x` grows to `(floor + x) × (1 + ρ)/(1 − ρ)`. A slower list still puts nothing out twice up to the 32 s: a machine only falls
back for a moment.

Tested with no IO in `crates/sonnette-core/tests/ring_tree/`: four roots, two leaves and
four machines on clocks that are up to 5 % wrong. In 2 000 runs with a list within the 27 s,
no machine saw any change of its lease. In 2 000 others with lost and late messages, restarts
of roots and leaves, and lists that overlap or never arrive, no lease outlived the
one behind it, and the shares were those of a ring that never changed once it was over.

The simulation ([simulation.md](simulation.md), "The ring and the tree together") has them with
messages that take time, and with one or two levels of nodes. In 2 700 runs without a
fault and with every kind of fault, no list within the bound of a level cost a lease there.
The fastest list that did took 1.28 times the bound below one node, and 1.52 times the one
below two.

## Invariants of a ring

[invariants.md](invariants.md) has them, under O1 to O4.

## What is not in it

- **Finding out that an allocator is dead**, and telling everybody: D12.
- **Replicas** of the leases on the next allocators of the ring: D31.
- **Moving the leases from the old owner to the new one.** Dynamo transfers its data (§4.9).
  ATC'22 §4.2 computes the state from the requests of the clients, and so does learning
  mode. Stored leases are the way to have both.
- **Moving a resource because it is busy.** The ring counts resources. Weights are for
  allocators of different sizes.
- **A resource on two allocators**: a tree.
