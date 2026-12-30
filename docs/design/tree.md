# A tree of allocators

Built: an allocator whose capacity is a lease, and claims that stand for several
clients (#77); the node that asks its parent (#78), `Node` in [api.md](api.md);
an example (#79), `crates/sonnette/examples/tree.rs`.
The simulation has a shape for it (#80): [simulation.md](simulation.md), "The tree". This file
is the design.

A tree spreads **one resource** over many allocators. It is for a resource
whose clients are too many for one allocator, or live in several regions. When
there are many resources and each has few clients, a ring fits better
([hierarchy.md](hierarchy.md)).

Sources: design.md:96-108, 204-220, 418-426, 503-542, 548-599, 611-623,
681-715, 767-805; server.go:228-324, 813-895; doorman.proto:73-107. The Go code
says of itself that "a multi-level tree is not supported" (server.go:18-20) and
has `TODO`s in the request to the parent (server.go:245, 248). The Python
simulation of Doorman has the whole tree, for three levels. So this file
follows design.md, then `simulation/`, then the Go code (OQ-S34).

## Words

```text
                 root            capacity from its configuration
               /      \
            east      west       nodes in the middle: capacity from a lease
           /    \        \
       leaf 1  leaf 2   leaf 3   leaves: capacity from a lease
        a  b     c        d      clients: the machines that admit work
```

A **node** is an allocator whose capacity is a lease. For what is **below**, its
children, it is an allocator. For its **parent** it is a client
(design.md:418). Children are clients, nodes, or both (design.md:214).
`d` is the number of steps from a client to the root: 1 for one allocator alone,
3 in the picture. `R1` is the refresh interval that the root gives out, `R2` the
one of the next level, down to `Rd`, the one that clients get.

Doorman draws the tree the other way up: its root is the lowest level.

## The rules in short

1. A node asks its parent for each (tenant, resource): the sum of the wants
   below, and the number of clients below.
2. The grant of the parent is the capacity of this tenant in this node.
3. A node never grants for longer than what is left of its own lease.
4. A node without a lease of its own gives no grant.
5. A node that starts listens for one refresh interval before it asks.
6. Everything else is as for one allocator.

## What a node asks

Source: `ServerCapacityResourceRequest`, doorman.proto:73-83; design.md:214,
548-576; server_state_wrapper.py:305-334.

The request is the one of a client ([lease-protocol.md](lease-protocol.md)),
with one more field. Each entry is for one (tenant, resource):

| Field | What a node puts there |
|---|---|
| `wants` | The sum of the `wants` below |
| `has` | The capacity of its own lease, if it is still valid. A node that just started and has none: the sum of what its children say they have ("Restarts") |
| `clients` | How many clients below want more than zero, counted down to the machines: a node below adds its own number. At least 1. A machine says 1 |

`clients` is Doorman's `num_clients` (doorman.proto:75). Doorman counts every
client, also one that wants nothing (resource.go:198). Here an idle client does
not count, because it would give its share to the busy clients beside it (D23).

### One entry per tenant, not one per resource

Doorman's node sends one sum per resource and priority. The parent then cannot
see tenants. Capacity 90, X wants 60 on leaf 1 and 60 on leaf 2, Y wants 60 on
leaf 2:

```text
                 one sum per resource    one entry per tenant    one flat allocator
leaf 1, X            30                      22                      22
leaf 2, X            30                      23                      23
leaf 2, Y            30                      45                      45
```

With one sum X gets twice the share of Y, which is what OQ-P4 is there to avoid.
So a node sends one entry per tenant (D20).

**What it costs.** The root handles one entry per tenant and child, instead of
one per child. An example with 8 000 clients that each work for 10 of 1 000
tenants, behind 10 leaves, with `R1 = 16 s` and 8 s for the clients:

| | Entries per second at the root | Leases in its books |
|---|---|---|
| One flat allocator | 10 000 | 80 000 |
| Tree, one sum per resource (Doorman) | 0.6 | 10 |
| Tree, one entry per tenant | 625 | 10 000 |

A leaf then sends 1 000 entries every 16 s, and handles 1 000 per second from
its clients. The gain comes from the clients that share a tenant and a leaf.
When each tenant has one machine only, a tree saves nothing but the longer
interval, and a ring or one resource per tenant is the better answer.

## How the capacity is split

- **Between tenants: at the root only.** It runs the first of the two steps of
  [algorithms.md](algorithms.md), "Two levels", with the `Weights`. It is the
  only place that needs weights.
- **Inside a tenant: at every level.** The root, and then each node, splits the
  share of the tenant between the children, with `clients` as the weight. This
  is Doorman's arithmetic for subclients (algorithm.go:112-126, 227-233), and
  the weight is per claim already (D13).
- A node has one capacity **per tenant**. What tenant X leaves unused in a leaf
  goes to the others through the root, not inside the leaf.

An example with three levels. Capacity 100. X wants 40 on each of a, b, c and d
of the picture. Y wants 30 on leaf 3.

```text
root      X wants 160, Y wants 30        Y 30, X 70
root      X: east (120, 3 clients), west (40, 1 client)      52 and 18
east      X: leaf 1 (80, 2), leaf 2 (40, 1)                  34 and 18
leaf 1    X: a, b                                            17 and 17
```

One flat allocator gives 17, 17, 18 and 18 too.

### What is the same as with one flat allocator, and what is not

- **The tenants: the same, unit for unit.** The sum of the wants of a tenant is
  the same number however it was added up.
- **The clients of a tenant: not always.** The parent knows the sum and the
  number, not who wants what. Capacity 100, one tenant, leaf 1 with clients that
  want 1 and 100, leaf 2 with one that wants 100:

  ```text
                 leaf 1              leaf 2
  one allocator  1 and 49            50
  a tree         66: 1 and 65        34
  ```

  The parent takes leaf 1 for two clients that want 50.5 each. This is
  Doorman's behaviour and it is kept (OQ-S35).
- **What is always true:** every client gets at least `min(wants, S / N)`, less
  the rounding, with `S` the share of its tenant and `N` the number of its
  clients that want something. A child gets at least `min(its wants, S × n / N)`
  for its `n` clients, and the same holds one level lower. And nothing is left
  unused: the clients of the tenant get `min(S, total wants)` together. Checked
  on 100 000 random tenants with two levels; the largest miss was below one
  unit.
- When all the wants fit, or when every client of the tenant wants more than
  `S / N`, the shares are those of the flat allocator, less the rounding.

### The other algorithms

- **ProportionalShare**: the equal part is sure too; the extra part follows the sum
  of a child. But this algorithm divides by all the claims, also those that want
  nothing ([algorithms.md](algorithms.md)). So here `N` counts an idle client that keeps
  its entry, and a node below which nobody wants anything counts as one. An
  entry that nobody uses any more goes on counting at the parent until it expires, for
  one `L` at most (OQ-S73).
- **Static** (`share = min(capacity, wants)` per client): a child gets
  `min(capacity, sum)`, and each of its clients `min(that, wants)`. This is
  `min(capacity, wants)`, as without a tree. **None** gives the wants. Neither
  respects the capacity, so what follows on shortfall is not about them.
- **Every node must run the same algorithm.** The program configures it. Doorman's
  parent sends it (server.go:296, 887), while design.md:420 has every server load
  the same configuration. An algorithm is a value of Rust here, so sonnette does
  the second (D22).

### Groups (DRF)

The root runs DRF between the tenants ([dimensions.md](dimensions.md)). Inside a
tenant, the root and each node run it between the children, with the grants of
the tenant as the capacities. No tenant level is needed in a node.

A child has one weight for the whole group: the number of its clients that want
something of **any** resource of the group. The node sends this number in every
entry of the group, and the parent uses the largest one that it has for this
tenant and child (OQ-S39). All nodes must have the same groups. A resource for which
the node has no lease for the tenant does not count in the split (OQ-S68).

The parent sees one mix per child. Clients with different mixes leave some
capacity unused, as OQ-S31 says for the clients of a tenant.

## The lease of a node

### Never longer than its own

Source: design.md:512, 622; algorithm.py:116-122.

A node applies a grant as a client does: its lease ends at `E = s + L'` on its
own clock, counted from its request and shortened for drift
([lease-protocol.md](lease-protocol.md), "Time"). When it grants at `p`, the
lease length is

```text
min(L, E − p)
```

and the child shortens it again on its side. So every lease below ends before
the lease above, whatever the clocks do within `max_clock_drift`: no client uses
capacity that the root already counts as free.

`E` must not go back. A renewal can end a little earlier than the lease that it
replaces, when its answer was slow: a parent whose own lease ends at 100 grants
at 40 a lease that ends for the child at `40 + 60 × 0.905 = 94.3`. The next
request leaves at 45, arrives at 47, and gives `45 + 53 × 0.905 = 93.0`. Leases
below may run until 94.3. So (D24):

- a node keeps the later of the two ends, and takes the new capacity at once;
- an allocator that renews a lease records the later of the two expiries. It
  matters when the configured `L` goes down.

### How long is left for the clients

Each level loses the drift margin (a factor 0.905 with 5 %) and up to one refresh
interval. The shortest lease that a machine applies in a calm run:

```text
m0 = L        mk = mk−1 × (1 − ρ)/(1 + ρ) − Rk        for k = 1 to d
```

| `L` | Refresh intervals | `md`, what is left when the last refresh is due |
|---|---|---|
| 60 s | 16, 8 | 26 s |
| 60 s | 16, 8, 5 | 19 s |
| 60 s | 20, 10, 5 | 14 s |
| 120 s | 40, 20, 10, 5 | 20 s |
| 60 s | 40, 20, 10, 5 | below zero: leases end between two refreshes |

`md` must be above zero, and it is the time that a lost message or a restart may
take before clients fall back. The library cannot check it, because a node does
not see the levels above. The documentation of the `sonnette` crate has the
rule, under "One resource, many allocators".

### Near the end of a lease

Source: algorithm.py:124-129.

If the refresh interval reaches the end of the lease, Doorman's simulation tells
the child to come back one second before the end. sonnette gives

```text
refresh interval = min(R, lease length / 2)
```

because times are not whole seconds (D15) and the child counts its lease about
10 % shorter (OQ-S36). In a calm run `md` above is large enough and this changes
nothing. A lease with nothing left (`E − p` is zero) is no lease. A short one is
still given: it is right for as long as it lasts.

### A node without a lease

Source: design.md:530; resource.go:62-70.

Before its first grant, and once its lease has expired, a node has a capacity of
zero for this tenant and resource. Doorman then gives leases of zero. sonnette
**gives no grant** for the entry (D21). A grant of zero is a valid lease, and it
would replace the fallback of the client by "nothing": a client with a safe
capacity would be better off with a dead leaf than with a leaf that lost its
parent. Without a grant:

- the client keeps the lease that it has until its end, then falls back
  (design.md:393-395);
- the other entries of the request are answered as usual;
- the node keeps the wants of the entry for its own request, for one lease length
  `L`, with nothing granted. If its books still have a capacity for the client, that
  stays, and the entry ends when that ends (OQ-S69);
- the client asks again after 5 s, its floor, if it has no lease for the entry. Its other
  leases do not make it wait longer ([lease-protocol.md](lease-protocol.md), "When the
  client asks"). If it still has one, that one counts with its interval.

A tenant that is new in a leaf goes through this: its first answer has no grant,
the leaf asks its parent at once ("When a node asks"), and the grant comes with
the second or third request of the client, 5 or 10 s later.

A node that is still in learning mode follows the same rule: no lease, no grant.

### Example: the parent is gone

One leaf, `L = 60 s`, 10 s between the refreshes of the clients, clocks that
agree. The leaf asked at 0 and never reaches the root again. Its lease ends at
54.3. The last requests of one client:

| Client asks at | Lease length | Refresh interval | The client's lease ends at |
|---|---|---|---|
| 30 | 24.3 | 10 | 52.0 |
| 40 | 14.3 | 7.1 | 52.9 |
| 47.1 | 7.1 | 3.6, so 5 (the floor) | 53.6 |
| 52.1 | 2.1 | 1.1, so 5 | 54.1 |
| 57.1 | no grant | | it falls back since 54.1 |

The root counts the lease of the leaf until 60, then gives the capacity to the
others.

### The safe capacity

Source: resource.go:81-96, with a `TODO` for subclients (89-90); server.go:295, 888.

The safe capacity is for **one machine**. The root computes it: the configured
one, or the capacity divided by the sum of the `clients` in its books. A node
hands down the last one that it got from its parent, as it is, and does not
configure one. So the machines below one root have the same safe capacity,
however deep they are.

A node does not use it for itself. `resource.go:65` has a note that asks for it;
design.md:530 says zero. When the lease of a node ends, all leases below have
ended, and each machine is on its own safe capacity already.

## When a node asks

Source: design.md:623, 681-715; algorithm.py:91-99.

A node asks its parent when a client would, with the same `RefreshPolicy`: after
the refresh interval of its grants, with the same floor, timeout, wait after a
failure, and early refresh when the wants of an entry change a lot
([lease-protocol.md](lease-protocol.md), "When the client asks"). A tenant or a
resource that is new below is a change from zero.

**The interval halves at each level away from the root**: `Rk = R1 / 2^(k−1)`.
The lower levels are then quicker than the ones above, and a change crosses the
whole tree in less than `2 × R1`. The program configures the interval of each
node; the design gives a helper that takes the root's configuration and a level
([api.md](api.md)).

**The floor.** Clients wait at least 5 s by default. An interval below that is not
an error, it just does not make anything faster. To use the floor well, start at
the bottom: `Rd = 5 s`, so `R1 = 10 s` for two levels and 20 s for three. Then
choose `L` with the table above.

**When nothing is left below** for an entry, the node asks for zero. Once that is
answered it leaves the entry out, and the parent forgets it when it expires. It
sends no release: a late one could free a lease that is in use again (OQ-S27).
A resource that the program removes from the node is left out at once, without
asking for zero: leases below may still be in use, and the parent counts them until
the lease of the node ends.

## How fast the shares converge

For one allocator it takes three rounds ([algorithms.md](algorithms.md)). In a
tree:

> If the wants, the clients, the weights and the capacity do not change, and no
> message is lost, then every client holds its share after at most
> `3 × (R1 + … + Rd)`, plus the time of the messages. Each `Rk` is at least the
> floor.

Why:

1. **Up**, `R1 + … + Rd`. Each level learns the wants of the one below within
   one interval. Then the root knows them all.
2. **Down**, `2 × (R1 + … + Rd)`. With the wants known, the children of the root
   have their shares after two rounds of `R1`. Their capacity no longer changes,
   so the next level has its shares after two rounds of `R2`, and so on.

With halved intervals this is less than `6 × R1`. Doorman saw "a max of 2
minutes" in its tree of three levels (design.md:787). The largest times in a
prototype, with random wants, phases and shapes, and no early refresh:

| `d` | Intervals | Runs | Largest time, in sums of the intervals |
|---|---|---|---|
| 1 | 20 s | 600 | 2.0 |
| 2 | 20, 10 | 600 | 2.3 |
| 3 | 20, 10, 5 | 400 | 2.2 |
| 4 | 40, 20, 10, 5 | 240 | 1.5 |

The time needs a lease that is long enough: four levels with `L = 60 s` took more
than three sums, because leases ended between two refreshes. Counted in rounds
where every process asks once, in any order, it is `3 × d`: one round can move a
change by one level only.

## Shortfall

Source: design.md:785-805; algorithms.md:5.

A parent can lower a node below what the node has given out. The parent hands
the difference to somebody else at once, while the clients of the node still use
it. sonnette keeps this, as Doorman does: the way to avoid it slows down
convergence (design.md:801; OQ-P5).

Example: capacity 120, `R1 = 20 s`, `R2 = 10 s`. X has the clients a and b on
leaf 1, which want 60 each and have it. Y has c on leaf 2, which wants 120 and has
nothing yet.

| Time | What happens | a | b | c | Out |
|---|---|---|---|---|---|
| 0 | | 60 | 60 | 0 | 120 |
| 4 | leaf 1 asks. X has a share of 60 now, so leaf 1 goes from 120 to 60 | 60 | 60 | 0 | 120 |
| 5 | leaf 2 asks and gets 60 for Y | 60 | 60 | 0 | 120 |
| 10 | c asks leaf 2 | 60 | 60 | 60 | **180** |
| 12 | a asks. b has 60 of the 60, so nothing is left for a | 0 | 60 | 60 | 120 |
| 13 | b asks and gets its share | 0 | 30 | 60 | 90 |
| 22 | a asks | 30 | 30 | 60 | 120 |

At 12, a drops to zero for one interval: OQ-S7, one level lower.

### The bound

For a tenant and a resource in a node `n`, let `cap(n)` be the capacity of its
lease and `B(n)` the sum of what it has granted (its books). Its **shortfall** is
`max(0, B(n) − cap(n))`.

- **How much, in one node.** `B(n)` is never above the largest capacity that `n`
  had during the last `L`. While it is above `cap(n)`, it can only go down.
  Learning mode is the exception, below.
- **How much, in the tree.** What the machines hold is at most the capacity, plus
  the shortfall of every node, plus the machines in a shrink window (I3):

  ```text
  held ≤ C + sum over nodes of shortfall(n) + sum over machines of max(0, held − booked)
  ```

  where the difference between what a node holds and what its parent has booked
  counts in the same way.
- **There is no fixed percentage.** The parent can take everything from one leaf
  and give it to another: twice the capacity is out for a moment. If answers get
  lost at the wrong time this can repeat before the first lease ends.
- **When it ends, with no lost message.** Every child of `n` asks within one
  interval, and after that `B(n) ≤ cap(n)`. A cut at the root has reached every
  machine after `R2 + … + Rd` (floor included), which is less than `R1` with
  halved intervals. In the prototype the shortfall of a node ended at the latest
  10.0 s after its last cut, with `R2 = 10 s`. design.md:793 says "a single refresh interval".
  The simulation judges the rule itself: once every child has asked after the cut, the
  shortfall is over. A child that left without a release asks no more, so then
  it lasts until that lease ends.
- **When it ends, always.** At the latest one `L` after the cut, when the leases
  end.
- **In learning mode** the node gives back what the children claim, whatever its
  capacity (design.md:540; OQ-S37). A cut during that time lasts until learning
  mode ends, and then the rules above hold.

Doorman's 106.05 % (design.md:798) is the largest value of one run. The prototype,
with 45 clients, a capacity of 500 and three levels as in that run, 8 runs of
half an hour each:

| | Used, on average | Largest |
|---|---|---|
| Doorman, no failures (design.md:787) | 96.8 % | not given |
| Doorman, with failures (design.md:787, 798) | 96.6 % | 106.05 % |
| Prototype, intervals 8, 4, 2 as Doorman, no failures | 99.7 % | 100.2 % |
| Prototype, the same, with failures | 98.2 % | 109.2 % |
| Prototype, intervals 20, 10, 5, no failures | 99.2 % | 100.0 % |
| Prototype, the same, with failures | 95.2 % | 106.9 % |
| Simulation, intervals 20, 10, 5, no failures, 24 runs | 99.3 % | 100.3 % |
| Simulation, the same, with failures, 24 runs | 96.1 % | 108.1 % |

So the code does what the prototype did. The last two rows are the shape `Doorman` of
[simulation.md](simulation.md), with `FairShare`. One run with failures had from 90.7 to 99.2 % in
use, and half of them never had more than 104.1 % out. In 8 more runs the largest was 110.7 %.
The largest shortfall of one node was 2.0 % of the capacity without failures, and 27.3 % with them.

The failures are the three kinds of scenario_seven.py. The algorithms differ
(Doorman's run used a simple proportional one), so the numbers say that the size
is the same, not more. "Used" is of the smaller of the capacity and the wants.
Under harsher faults (lost messages, splits, restarts of up to 80 s, wants that
jump from 0 to 300) the largest value in the prototype was 132 %.

The simulation goes further: its moves take the capacity of whole tenants away at once, or give a
tenant wants without a limit. The largest values of 200 seeds at each level of faults
([simulation.md](simulation.md), "Faults"), as parts of the capacity at the root:

| | Calm | Network | Restarts | Clocks | Top |
|---|---|---|---|---|---|
| Out, two levels | 133 % | 175 % | 149 % | 196 % | 141 % |
| Out, three levels | 166 % | 151 % | 150 % | 173 % | 200 % |
| Shortfall of one node below the root | 100 % | 99 % | 95 % | 100 % | 100 % |
| Shortfall of one node, one level lower | 94 % | 97 % | 91 % | 73 % | 100 % |

These differ from campaign to campaign: an earlier one had 175 % with no fault at all. So it is as
said above: twice the capacity can be out for a moment, and the faults matter less than how much the
parent takes away at once. The 200 % are 2 units of a capacity of 1. The simulation
reports these numbers and does not fail on them (OQ-P5).

## Restarts

Source: design.md:426-437, 503-542.

A node is one identifier for its parent, whichever process is active. The new
process starts empty, keeps the identifier of the node, and takes a first `seq`
above those used before (OQ-S26). In Doorman each task has its own identifier
(server.go:230; design.md:424). The capacity of the old one would then stay reserved until its
lease ends, and the new one would get only what is free.

**The root** restarts as one allocator does ([failover.md](failover.md)): it
learns for `L`, and gives each node back the `has` that it claims.

**A node** has two things to learn: what its children have, and what it has
itself. If it asked its parent at once, it would ask for less than its children
use, because it has not heard them yet. The parent would lower it and give the
rest away. So (D21):

1. **Listen.** For one refresh interval `R` of its children after the start, the
   node records what they say (`wants`, `has`, `clients`), gives no grant because
   it has no lease, and does not ask its parent. The children keep their leases.
2. **Ask.** Its first request has the sums. `has` is the sum of the claims, for a
   parent that is in learning mode too.
3. **Learn.** From its first grant until `L` after the start, it gives back what
   each child claims, never for longer than its own lease.
4. Then the algorithm runs.

A learning mode of zero turns all of this off, also the listening. If the
duration is shorter than `R`, the node listens for that long. Each resource has its own
`R`, so the node can ask for one while it still listens for another (OQ-S70).

In the prototype, with three full leaves of four clients and one leaf that
restarts, 100 runs: with the listening, never more than 100 % of the capacity was
out. Without it, up to 122 %, and 106 % on average over the runs. No client lost
its capacity in either case.

What remains:

- A child that does not ask during the listening, because it waits after failures,
  is not in the sums. The parent frees its part, and the child uses it until its
  lease ends: a shrink window, as in I3.
- New clients get nothing until learning mode ends, as with one allocator.
- When a restart takes so long that the leases below end, the machines fall back
  and come back with no `has`.

**A node that dies for good.** Its lease at the parent, and all leases below, end
within `L` (design.md:230).

**A machine that moves to another leaf** is a new client there: it must stop using
its lease first, and must not claim it. Leaf 2 in learning mode would give back
what leaf 1 has granted, and the capacity would be out twice. The program starts
a new `Client` for the new leaf (OQ-S38).

**With stored leases** ([failover.md](failover.md)) a node that loads complete books needs neither the
listening nor learning mode. Its own lease is not in those books: it asks its
parent at once, with the loaded wants, and grants again when the answer is there.
A stored lease needs its `clients` as well, and a change of that number alone is a
change to save. `Node` and `RingNode` keep their leases in memory only: v0.1 has no node with stored leases. The parts for a node with stored
leases are there (`StoredAllocator::set_parent_lease`), and the program puts them
together with a client of its own.

## Invariants of a tree

[invariants.md](invariants.md) has them, under T1 to T4. The prototype checked T1,
T2 and T3 after every event of 180 runs with drifting clocks, lost and late messages,
splits and restarts, on trees of one, two and three levels. A child that grants
for longer than its own lease was caught in 24 runs out of 24.
The simulation judges them on the real code ([simulation.md](simulation.md), "Judges"): 1000 seeds on
trees of two and three levels, 200 at each level of faults, broke none.

## What is not in it

- **A push from the parent.** A node learns of a cut when it asks.
- **More than the wants, to be ready for new clients.** design.md:621 allows it. D8
  does not (OQ-S40).
- **Priorities** (doorman.proto:73-77): OQ-S17.
- **Finding the parent.** The program knows it (D12).
- **Another parent for the same node while leases are out.** Its old parent still
  counts them. The program lets the lease end first, or starts a new node.
  When the roots are on a ring, the old root stops being the owner, and the node
  takes its lease along. This is `RingNode`: [ring.md](ring.md), "With a tree".
