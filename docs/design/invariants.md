# Invariants

The properties that the simulation checks. Each has a judge in
`sonnette-sim` ([simulation.md](simulation.md)) and, where it concerns one
state machine alone, unit and property tests in `sonnette-core`. The tests in
`crates/sonnette-core/tests/end_to_end` check I1, I2 and I4 to I7 on an
allocator and its clients together, without moonpool, and I9 with a group of
two resources.

## Words

For one resource:

| Symbol | Meaning |
|---|---|
| `C(t)` | The configured capacity at time `t` |
| `L`, `R` | The lease length and the refresh interval |
| `ρ` | The bound on the rate error of any clock (`max_clock_drift`) |
| books, `B(t)` | The sum, over the leases in the allocator's store, of the capacity granted. What the allocator believes is out |
| held, `H(t)` | The sum, over all clients, of the capacity of the lease that each client holds and has not dropped. What is really out |
| share | What the algorithm gives a client for the current wants ([algorithms.md](algorithms.md)) |

Times in this file are times of the world, which only the simulation can
see. Each process has its own clock.

A resource is **settled** at time `t` if, for the whole time since
`t − 2L / (1 − ρ)`: the allocator did not restart, the capacity did not go
down, and the resource was not in learning mode.

A load of stored leases ([failover.md](failover.md), "Stored leases") counts as a
restart, unless the resource is complete. Complete leases are the books of the earlier
owner at one moment. So if the resource was settled at that moment, and the capacity is not
lower now, it stays settled. If not, the load counts as a restart here too: the leases of
clients that are gone count for their whole length again. All this is for a
storage that never says "answer anyway" and always gives a term.

## I1. The books never exceed the capacity

For a resource whose algorithm respects the capacity:

1. Each grant made outside learning mode is at most
   `max(0, C − (books of the other clients))`.
2. So outside learning mode the books never grow while they are above the
   capacity.
3. On a settled resource, `B(t) ≤ C(t)` at all times.

Source: algorithms.md:3 ("Algorithms guarantee that they will not have more
outstanding leases than there is available capacity"); algorithm.go:120,
239.

When the resource is not settled the books can be above the capacity, and
only for these reasons:

| Window | Why | Bound on the books | Ends |
|---|---|---|---|
| Learning mode | The allocator gives back what clients claim, without a check (algorithm.go:297-302; server_test.go:361-365) | The sum of the claims | At most `L` after learning mode ends: every lease was refreshed under the algorithm or has expired |
| After the capacity went down | Leases granted under the old capacity are still out | The old capacity | At most `L` after the change, and two refresh rounds if every client refreshes |

## I2. A client never uses a lease that the allocator has freed

Every lease that a client holds was granted by an allocator to this client,
for this tenant and resource, with this capacity, in answer to the request
with this `seq`.

The client drops the lease no later than the allocator can count it as
free. With `g` the time when the allocator made the grant, no work is
admitted on that lease after `g + L / (1 + ρ)`. This must hold for every
clock that the client can have. So when a client applies a lease at `a`, with
a time `e` left on its own clock, `a + e / (1 − ρ)` is at most
`g + L / (1 + ρ)`. The judge checks this too: a lease that is counted too long
is then seen at once, and not only when it is used at its very end.

Source: design.md:230, 281; D2, D3. This holds for any loss, delay,
duplication or reordering of messages, and for any restart, as long as
every clock stays within `ρ`, and the program does two things: a client that
restarts under the same identifier starts from a new `seq` (OQ-S26), and a
client does not use a (tenant, resource) again while a release of it can
still arrive (OQ-S27).

With stored leases, a grant that was decided and whose response did not leave is no grant that a
client can hold. And I2 holds across a load too: the new owner counts each lease from the load,
which is after the grant, and an owner that was replaced answers nothing more. If a check is
good for a while, it can answer for that time, and the new owner serves the resource and counts
its leases only after a pause that is longer. What the storage lets an allocator answer without
a save is the exception: such a lease can be in use while the next allocator counts it as free,
for one lease length at most.

## I3. What is really out, and the 106 % of the brief

`H(t)` can be above `B(t)`, and so above the capacity, on a settled
resource too. This is a **shrink window**:

1. The allocator lowers the grant of a client from `x` to `y` and frees
   `x − y` at once (store.go:153-167; algorithm.go:120).
2. Until the client applies the response, it still holds `x`.
3. If the response is lost, the client holds `x` until its next successful
   refresh or until the lease expires.

An old request that arrives late or twice does the same: the allocator decides
again with the old wants (OQ-S14), and the client ignores the answer. So does a
late release (OQ-S27).

Meanwhile the allocator may grant the freed `x − y` to another client.
Doorman accepts this: "after one refresh cycle things should have
converged" (algorithms.md:3).

So the exact statement is:

```text
H(t) ≤ B(t) + sum over clients of max(0, held(c) − booked(c))
```

where each term of the sum is a client in a shrink window, and by I2 each
such window ends at most `L / (1 + ρ)` after the grant that the client
still holds.

There is no fixed percentage. Doorman's 106.05 % is the worst value seen in
one simulated run of a three-level tree with random failures
(design.md:783-799). It measures shortfall between levels of the tree
(design.md:793; algorithms.md:5), which one allocator does not have. The simulation
of sonnette therefore **checks I1 and I2 exactly, and reports** the largest
`H(t) / C(t)` of each campaign as a number. No run fails
above a fixed ratio (OQ-P5).

Two things are not part of that number, because the allocator does nothing
wrong in them. After the capacity went down, the old one counts until the
resource is settled. After a client claimed what it does not hold, the resource
does not count until it is settled: learning mode gives such a claim back.

A client that is frozen or gone uses nothing. Its lease counts until it expires,
or until the client is gone, and not until the client wakes up and drops it.

Work admitted under a fallback mode is not part of `H(t)`: the optimistic
mode can exceed the capacity by design (design.md:288).

## I4. After expiry, only the fallback

On its own clock, once a lease has expired and until a new grant is
applied, a client admits only what its fallback policy allows
(design.md:281, 283-291, 393-395):

| Mode | Admitted after expiry |
|---|---|
| Pessimistic | Nothing |
| Optimistic | At most the rate `wants` |
| Safe capacity | At most the safe capacity of the last response, or nothing if there was none |

The brief states this as "a client never admits work after its lease
expires on its own clock" and also asks that each fallback mode behaves as
configured. The two fit together as written here: the lease is never used
after its expiry; what is admitted afterwards comes from the fallback
(OQ-S4).

## I5. A client admits no more than its limit

For each client and each (tenant, resource), over any interval of its own
clock, the admitted amount is at most one burst plus the integral of the
limit over the interval. The limit is the capacity of the lease, or the
fallback limit. The burst is one second of the limit by default; when the
limit changes in the interval, it is the largest of the bursts.

Seen from the world, a clock that runs fast adds at most the factor
`1 + ρ`.

The judge checks this with a token bucket of its own, on the fastest clock.
That is a little stricter, as is the default limiter
([lease-protocol.md](lease-protocol.md), "How the client enforces a grant"): a
new bucket is empty, and a lower limit drops the tokens above its size.

Source: ATC'22 §4.2 (local token bucket); design.md:15 (the client is
responsible for upholding its limit), 846.

## I6. Learning mode

While a resource is in learning mode (design.md:536-542;
algorithm.go:297-302):

1. Each grant equals the `has` of the request.
2. A request with no `has` gets zero.
3. Learning mode ends when the allocator's clock passes its start time
   plus the learning mode duration, and not before. With a duration of
   zero there is none (server.go:172-177).
4. For a resource that is taken over, 3 counts from that moment, and the duration is
   at least the lease length and the length of each saved lease. If its leases are
   complete, there is no learning mode. A load is complete only if a learning mode was over
   before it.

5. The `has` of a request is what its client holds when it sends it, or nothing if it holds
   nothing. So a client keeps its lease through a restart of the allocator or a move on a
   ring. A node without a lease says what is claimed below it ([tree.md](tree.md),
   "Restarts"). The simulation judges this one in `claim`, for all but the claims that the
   workload forges.

## I7. Fair shares, soon

If, for a resource, the wants, the set of live clients, the capacity and
the weights do not change, no message is lost, and the resource is
settled, then after **three rounds**, in each of which every client
refreshes at least once (two rounds if the allocator already knew the wants),
each client holds its share ([algorithms.md](algorithms.md), "How fast the shares
converge").

The rounds are short, because each client asks in time
([lease-protocol.md](lease-protocol.md), "When the client asks"). On its own
clock:

- after an answer, at the refresh interval or 5 s, whichever is longer, and after 5 s
  if something that it asked for has no lease then;
- when its wants changed a lot, 5 s after its last request;
- for something new, at once;
- without an answer, at the latest 65 s after the request: the timeout and the
  longest wait after a failure.

On the clock of the world each of these takes up to `1 / (1 − ρ)` times
longer, which is a little more than `1 + ρ`. The judge counts the rounds in the
event stream, and refuses a client that asks late. A round is over when each
client has sent a request in it and applied the answer. While the allocator
still counts a lease of a client that left, no round starts. The rounds start
again when a late release frees the lease of a client that is back (OQ-S27):
the allocator has then forgotten what this client wants.

A run with faults is judged from the end of the faults on. A request that was
late can still arrive then: the rounds start again if it has other wants, and
wait until the lease that it brings back expires if its client has left.

The interval that a client waits is fixed when the answer arrives. A lease that
it gives back later does not bring its next request forward.

In the simulation "holds its share" is judged against the oracle, which is
written apart from the core. For FairShare the oracle is max-min fairness
over tenants and then over the clients of each tenant. The difference
allowed is the rounding ([algorithms.md](algorithms.md)):

- Each of the two levels lowers a share by less than one unit (less than two
  for ProportionalShare).
- They raise it by less than one unit per claim, and never above the wants.
- The total held is at most `min(C, total wants)`, and below it by fewer units
  than there are clients.

Consequences that the simulation also names, because the brief does:

- **Idle capacity moves.** When a tenant wants less than its share, the
  rest is held by the others: the total held is `min(C, total wants)`, less
  the rounding (design.md:17, "No capacity is left unused").
- **A tenant that wakes up** gets its share within the same bound, counted
  from its first request.
- **A tenant that leaves** without a release frees its capacity when its
  leases expire, at most `L / (1 − ρ)` later; with a release, at once.

For a resource in a group, see I9.

## I8. Determinism

The same sequence of calls with the same arguments gives the same results
from `sonnette-core`, on any machine. In the simulation, the same seed
gives the same event stream.

## I9. Groups: fair dominant shares

For a resource group with DRF ([dimensions.md](dimensions.md)). Tested in the
core, and judged in the simulation by the same judge as I7.

**Each resource alone.** I1 to I6 hold on each resource of the group as they
 are written, with its own capacity, lease length and learning mode. A new
 capacity on one resource moves the shares on the others, but it does not make
 their books exceed their capacity: only the resource whose capacity went down
 is not settled.

**The group.** If, for every resource of the group, the wants, the set of live
 clients, the capacities, the weights and the members do not change, no
 message is lost, and the resource is settled, then after **three rounds**
 (two if the allocator knew the wants) each client holds, on every resource of
 the group, its DRF share. A round is a time in which every client refreshes
 at least once all the resources of the group that it uses. The argument is in
 [dimensions.md](dimensions.md), "Convergence".

The judge compares with the oracle for the whole group at once: DRF between
the tenants, then between the clients of each tenant. The rounding is stated
on the part of its wants that a client gets, not in units
([dimensions.md](dimensions.md), "In integers"). The second level works on
rounded capacities, so the errors of the two levels add up. A run with a group
therefore uses wants of many thousands of units, of a similar size on
every resource: with very different sizes the rounding has no useful bound. The simulation reports how much rounding
the judge allowed, and its campaigns refuse more than 1 % of the wants.

**Between tenants**, tested in the core on `Drf` alone, within the rounding:

- each tenant that does not have all it wants has a bottleneck: a full
  resource that it wants, where nobody has a larger dominant share for its
  weight (§6.1);
- each has at least `min(all it wants, weight / total weight)` as its dominant
  share (sharing incentive, §6.2);
- none that lacks something would do better with the shares of another, scaled
  by the weights (no envy, §6.2);
- with one resource the shares are FairShare's.

"The total held is `min(C, total wants)`" (I7) does **not** hold for a group.
A resource can have capacity left when all those who want it are stopped by
another one, and when the clients of a tenant have different mixes (OQ-S31).

## I10. A refusal charges neither side

Built and tested for the machine alone (#87) and for both together (#88), and
judged in the simulation (#89). After an acquire on the quotas and the machine together
([machine-limit.md](machine-limit.md)) that is refused, for any reason, every
token bucket of the client and of the machine is as if the call had not been
made. After one that is admitted, each quota has lost its amount and, while the
machine limits, the tenant's cap has lost the cost.

Refused work is still counted by the machine, in the period: the next split and
the report use it.

The reason is the first one that applies in the order of the design. So
`MachineBusy` means that every quota would have admitted the work.

## I11. The machine only takes away

Built and tested: 1 (#88) and 2 to 5 (#87). All of them are judged in the
simulation (#89).

1. A machine never admits what a quota refuses. So I2, I4 and I5 hold with a
   machine as without one, and I1, I3, I6, I7 and I9 do not see it: they are
   about leases, which the machine does not change.
2. Before the first report, and while it does not limit, a machine refuses
   nothing.
3. While it limits, over any interval between two reports, each tenant gets at
   most one second of its cap plus its cap times the interval.
4. The caps come from the last report that counted. With the same calls before
   it, a higher usage in that report gives no tenant a higher cap.
5. For a steady demand `D` on a machine that can do `M`, both in units of cost
   per second, the rate admitted is at most `M` after `ceil(log2(D / M))`
   reports at the limit, the first one included, but for the rounding and for
   what the buckets still hold, one second of the budget at most. The
   limitation goes on until the usage is under the limit less the margin.

The simulation judges 1 to 4 with a model of the quotas and the machine on the
clock of the client: it has the only right answer to each piece of work. For 5
the demand is not steady there, so the judge takes what holds for any demand. A
cap is never above the budget, so `N` tenants get at most `N` times the budget.
The judge follows the largest queue that this allows, and refuses a usage that
needs more work than that. As the budget is halved at each report at the limit,
the usage must go down after `ceil(log2(N × D / M))` reports and the time to empty
the queue.

I7 is about what clients hold, so a tenant that its machine refuses still holds
its share. A judge that looks at admitted work must leave out what was refused
as `MachineBusy`.

## A tree of allocators

For the nodes of [tree.md](tree.md). T1, T2.1 to T2.3 and T3 are tested in the core, on one node
and on a tree of two levels with clocks that drift. T2.4, T4 and the shares are tested there on
trees of two and three levels with clocks that agree. With the roots on a ring, T1 and T3 are
tested in the core too. The simulation judges T1 and T3 in `above`, T2.1 in `books` (T2.2 and
T2.3 follow from it), and T2.4 and the end of T4 in `shortfall`, also with the roots on a ring.
There T3 is about the root that granted the lease, until that one gives the resource up. In a node, `cap(t)` is
the capacity of its lease for one tenant and resource, and zero without a valid
lease. The books `B(t)` are those of this tenant and resource. The root is an
allocator with a capacity from its configuration, and I1 to I9 hold for it as they
are written, with its children as the clients.

**T1. No lease outlives the one above.** Every lease that a node has granted ends,
on the clock of the node, at the end of the node's own lease or before. Source:
design.md:512, 622. It holds in learning mode too.

**T2. The books of a node.** For an algorithm that respects the capacity, and
except in learning mode and for one `L` after it:

1. each grant is at most `max(0, cap − (books of the other children))`;
2. so while the books are above `cap` they do not grow;
3. `B(t)` is at most the largest `cap` of the last `L`, on the clock of the node;
4. after a cut of `cap`, once every child has asked and applied the answer,
   `B(t) ≤ cap(t)`, until the next cut.

This replaces I1.3 for a node: its capacity goes down in normal operation.

**T3. I2 at every step.** While a client or a node holds a lease, the allocator
that granted it counts it, unless that one restarted. With T1: while a machine
uses a lease, every node above it that did not restart holds a valid lease, and
the root counts the capacity as granted.

**T4. What is really out.** What the machines hold is at most the books of the
root, plus the shortfall `max(0, B − cap)` of every node, plus, for every client
and node, what it holds above what its parent has booked for it. Every part ends:
[tree.md](tree.md), "The bound". The sum follows from I1, T2 and what the words mean, so no
judge has it. There is no fixed ratio, so the simulation reports the largest one per depth
(OQ-P5).

**I4 to I6 and I8** hold as they are written, for the machines and for each node. I6
applies to the grants that a node gives: without a lease of its own it gives none.

**I7 and I9 in a tree.** Under the conditions of I7, for every node and client,
after `3 × (R1 + … + Rd)`, or after `3 × d` rounds in which every process asks
once:

- the clients of each **tenant** hold together its share, the one of a single
  flat allocator, less the rounding;
- each client holds the share that the levels give it ([tree.md](tree.md), "How the
  capacity is split"), which is at least `min(wants, S / N)`. It is **not** always
  the share of the flat allocator (OQ-S35).

With `ProportionalShare`, `N` counts the claims that want nothing too, and the rounds start
when no allocator has an entry any more that nobody uses (OQ-S73).

## A ring of allocators

For the ring of [ring.md](ring.md), judged in the simulation by `owner` (O1, and O4.1)
and `move` (the safe case of O4). "The owner by a list" is the
allocator that the ring of this list gives. A resource on an allocator is **new** from
the moment when the allocator adds it, and I6 holds from then on, with this moment as the
start and a duration of at least `L`. I2 to I5 and I8 hold as they are written, and I1 for the
books of each allocator apart.

**O1. Only the owner grants.** At the moment of a grant, the allocator is the owner of the
resource by the list that it has then. Each request goes to the owner by the list that
the client has then. The version of the list of a process never goes down. An allocator that
missed a list grants nothing from the books that it had before, for what it owns by both lists: it
starts the resource again first (OQ-S71).

**O2. The lists decide alone.** Two processes with the same list have the same owner for every
resource. All resources with one ring key have the same owner. The tests of `Ring` check it.

**O3. What is really out, over all allocators.** What the clients hold of a resource is at most
the sum of the books of the allocators that granted some of it during the last `L`, plus the
shrink windows (I3). The books of an allocator that forgot the resource count as they were,
until each lease in them has expired. It follows from I2, and I1 bounds each of the books, so
no judge has it. The simulation reports the largest `H(t) / C(t)` instead.

**O4. One owner again.** Let `T` be the first time from which on every allocator that runs has
the newest list, or every client has it. After `T + L / (1 − ρ)`:

1. every lease that a client holds was granted by the owner by that list;
2. so I1 to I7 hold for the resource as with one allocator, which restarted when the owner
   added it.

If every process had the list before, the lists differ for no longer than the bound of
[ring.md](ring.md), "The safe case", and no message is lost, moving the resource puts
nothing out twice at any time: what is out is at most the capacity plus the shrink windows,
if that was so before. No client loses its lease. The machines below a node have a shorter
bound for theirs ([ring.md](ring.md), "With a tree").

A resource is settled only if it also did not move, and no other allocator granted any of it, in
the time that the definition of "settled" names. The simulation reports the longest time with
two owners that clients ask, and the largest `H(t) / C(t)` (OQ-P5).

The judge `move` looks at a list when nothing else happened to the resource for three leases:
no crash, no new capacity, no false claim. A capacity that
changes while the resource has no owner counts too: the new owner is the first one to say it. It takes the time from the first process with the
list to the last client, or to the new owner if that one is later. The old owner does not
count: without clients it does no harm. What is out is, for each client, the smaller one of
what it holds and what the last allocator that decided gave it. Learning mode does not
decide, so a shrink window that goes on through the move stays one. For slower lists the
judge says nothing, and the report has the fastest list that did harm.

The judge `fair` waits until every client has the newest list and its owner is settled.

## What is not an invariant

- **The books match what clients say.** A client may report a `has` that
  differs from the store. The store wins (algorithm.go:104-110).
- **A client always gets a grant.** In learning mode, and while others
  still hold the capacity, it gets zero.
- **No starvation under every schedule.** I7 holds when demand is stable. A
  resource whose demand never stops changing has no bound in the sources.
- **The usage stays under the limit.** A machine that is asked for too much goes
  over it again after each limitation ([machine-limit.md](machine-limit.md)).
- **More capacity, or fewer tenants, never lowers a share in a group.** DRF does
  not promise it (UCB/EECS-2011-18, §6.5, and §6.2, Theorem 9).
