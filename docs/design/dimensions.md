# Several resources per tenant

A tenant often uses several limited things at once: writes per second,
bytes per second, open streams. This file describes the two ways to share
them: each resource on its own, or a group of resources together with
Dominant Resource Fairness (DRF). Both are in v0.1.

`Drf` and the groups in the allocator are built, and the simulation runs them
(#33). Each crate has an example, `examples/multi_resource.rs` (#32), with the
numbers of "Writes and bytes" below.

## Independent resources

Each dimension is a **resource** with its own capacity, algorithm and
leases. Doorman already works this way: one request carries a list of
resources (design.md:336; doorman.proto:40-43) and the server decides each
one alone (server.go:794-811).

```text
request of client m1:
  (tenant A, writes/s)  wants 400  has 300
  (tenant A, bytes/s)   wants 8e6  has 8e6
  (tenant B, writes/s)  wants 50   has 50
```

The client admits a piece of work only if every resource it uses says yes.
The program calls `try_acquire` once per resource, or the helper that takes
several at once and takes tokens from all or from none.

### What goes wrong with independent resources

Take tenant A that is limited by bytes and tenant B that is limited by
writes. Each resource is shared fairly on its own, but a tenant can hold a
share of one resource that it cannot use, because it is held back by the
other. That capacity is wasted, and the allocator cannot see it.

A client lowers the damage by itself when its `wants` follows what it
really uses, since the unused part then goes to the others. DRF solves it
properly.

## Dominant Resource Fairness

Pierre asked for it in the first version on 2026-12-30.

Source: Ghodsi et al., technical report UCB/EECS-2011-18. A bare § in the rest
of this file is a section of it.

- The **dominant share** of a tenant is the largest of its shares over all
  resources: its share of writes, its share of bytes, and so on (§4).
- DRF applies max-min fairness to the dominant shares (§4).
- Weighted DRF divides each share by the weight of the user (§4.3).

A **resource group** is a set of resources that are decided together. A
resource is in one group at most, and one in no group is independent.

### Words

For a group with resources `j` and tenants `i`:

| Symbol | Meaning |
|---|---|
| `C(j)` | The capacity |
| `D(i,j)` | The wants: what tenant `i` would use if nothing limited it |
| `w(i)` | The weight of the tenant |
| `μ(i)` | The dominant share if it had all it wants: the largest `D(i,j) / C(j)` |
| `x(i)` | The part of its wants that it gets, from 0 to 1. The same on every resource |

The paper has tasks that each need the same vector of resources, and gives a
number of tasks (§4.1). For sonnette the wants are the vector, and the tenant
gets the part `x` of all of it: a rate can be divided (OQ-S29). So a group is
right for resources that are **used by the same work**. A tenant that writes
in one place and streams bytes in another, with no link between the two, is
slowed on both when one is full. Independent resources fit it better.

### Which algorithm

The paper has two forms of DRF. The scheduler of §4.2 gives out whole tasks
one at a time. **Progressive filling** (§6.1) assumes resources that can be
divided in small amounts. A rate is divisible, so sonnette follows §6.1.

There is one **level** for all tenants. It starts at zero and rises:

1. The dominant share of tenant `i` is `level × w(i)`, so it has the part
   `x(i) = level × w(i) / μ(i)` of its wants, on every resource (§6.1; §4.3
   for the weight).
2. When a resource is full, every tenant that wants some of it stops (§6.1).
   One that wants none of it goes on (§4.2).
3. A tenant with `x(i) = 1` has all it wants and stops. What it leaves goes to
   the others (§4.1).
4. The end is when everybody has stopped.

A resource with no capacity is full from the start: a tenant that wants some
of it gets nothing on the whole group (OQ-S30).

### In integers

The shares are whole units, rounded down (D5). This is FairShare's method
([algorithms.md](algorithms.md)) with one more dimension. Each tenant has, for
each resource, the number `e(i,j)`: what it would use of `j` if it held the
whole of its dominant resource `d`:

```text
e(i,j) = C(d) × D(i,j) / D(i,d)       counted in 2^-32 of a unit, rounded up
```

On its dominant resource, `e` is the capacity. Then, with `left(j)` the
capacity that is not given yet, and `rate(j)` the sum of `w × e(·,j)` over the
tenants that still run:

```text
sort the tenants by D(i,d) / (C(d) × w(i)), the level at which each has all
it wants (ties by position)

repeat until no tenant runs:
  tight = the resources with less left than the running tenants want
  none tight: everybody who runs gets all it wants. End
  j     = the tight resource with the lowest left(j) / rate(j)
  i     = the first tenant that runs
  if i has all it wants at the level left(j) / rate(j) or before:
    i gets D(i,·) and stops
  else, for each running tenant k that wants some of j, in order:
    level = the lowest left(l) / rate(l) over the tight resources l it wants
    k gets min(D(k,l), left(l), level × w(k) × e(k,l)) for each l, and stops

a tenant that stops leaves the sums: left(l) −= what it got,
                                     rate(l) −= w × e
```

- **Never more than the capacity**, because of `min(…, left(l))`.
- **Units that rounding drops stay in `left`** for the tenants that come
  later, as in FairShare.
- **With one resource the result is FairShare's, unit for unit.** There `e` is
  the capacity for everybody, and `level × w × e` is
  `left × weight / remaining weight`.
- "Tight" also makes the simple case exact: when all the wants fit, everybody
  gets them, whatever the rounding of `e`.
- Every comparison is between products of integers, so ties do not depend on
  the machine. With `u64` quantities and weights the products need up to 256
  bits. The implementation has a small private function for that.

**How far from the exact shares.** On a resource that is full, fewer units
 stay unused than there are tenants. But one unit of a scarce resource can
 stand for many units of another: if a tenant writes 25 kB at a time, one
 write/s more or less moves its bytes by 25 kB/s. So the error is stated on
 the part `x`. With `n` tenants, `s` the smallest wants of anybody that is not
 zero, and `r` the largest ratio between the wants of one tenant on two
 resources, it is about `n × r / s`: a tenant can lose the units that the last
 unit of the others stands for.

This is measured, not proved. The largest was `1.0 × n × r / s` on 22 million
random groups of up to 8 tenants and 3 resources, and `1.5 × n × r / s` in a
search for bad ones. The tests allow `4 × n × r / s`. For a client, after both
levels, `n` counts the tenants and the clients of its tenant, and `r` and `s` are
over all of these. The largest error was then `0.6 × n × r / s` on 94 000 random
groups of up to 5 tenants with 5 clients each, with wants of a million units and
more. The oracle of the simulation allows `4 × n × r / s` here too. Without `r` it is wrong:
the error went above `4 × n / s` in one random group of 15 000. An example, with
all weights 1:

```text
capacities (1852, 761 754, 79 068)

     wants                     exact, 3rd resource    in integers
A    (0, 721 703, 6 671)       2 815.5                (0, 299 997, 2 773)
B    (3 493, 198 725, 67 216)  14 024.0               (728, 41 462, 14 024)
C    (6 684, 3 705, 287 608)   31 114.2               (723, 401, 31 135)
D    (9 899, 2 522, 769 765)   31 114.2               (400, 102, 31 136)
```

The first resource stops B, C and D. B leaves a part of a unit of it, so C and
D stop a bit higher. One unit of it stands for 43 units of the third resource
for C and 78 for D, so half a unit more for C is 21 of them, and A has less.

So the error is **not small for every group**. When one unit of a scarce
resource stands for more units of another than some tenant wants in total, that
tenant can lose most of its share to the rounding of somebody else:

```text
capacities (999, 999 501 000, 1000)

     wants                    weight   exact             in integers
A    (1000, 0, 0)             1        49.95 %           499
B    (1000, 10^9, 0)          1        49.95 %           (499, 499 500 499, 0)
C    (0, 5 × 10^8, 0)         2        all               all
D    (0, 1000, 1000)          1        all               (0, 501, 501)
```

A leaves half a unit of the first resource. For B it is worth 500 000 units of
the second one, and D wanted 1 000 of these. D still has the dominant share of
the others that were stopped, and no capacity is exceeded.

The advice for a program: pick a unit so small that the wants are thousands of
units, and so that one unit of a resource never stands for a large number of
units of another. A tenant whose share of one resource rounds down to zero can
do no work.

### Examples

Each result comes from an exact calculation with fractions and from the
integer method above.

**The paper's example (§4.1).** 9 CPUs, 18 GB. A needs (1 CPU, 4 GB) per task
 and B (3 CPUs, 1 GB). Each wants nine tasks.

```text
     wants      μ                 gets       tasks   dominant share
A    (9, 36)    36/18 = 2         (3, 12)    3       2/3, memory
B    (27, 9)    27/9  = 3         (6, 2)     2       2/3, CPU
```

The CPUs are full at the level 2/3. Four GB are left, and nobody can use them
without a CPU.

**A tenant whose demand is met.** The same, but A wants one task only.

```text
     wants      gets             dominant share
A    (1, 4)     (1, 4)           2/9: it has all it wants
B    (27, 9)    (8, 2 2/3)       8/9. In integers (8, 2)
```

**A zero demand**, with the numbers of §6.2, Theorem 9. Two resources of 24.
 The tenants need (2, 0), (1, 2) and (0, 2) per task.

```text
     wants      gets, all three   gets, without T3
T1   (48, 0)    (18, 0)           (16, 0)
T2   (24, 48)   (6, 12)           (8, 16)
T3   (0, 48)    (0, 12)
```

The second resource is full at the level 1/2. T2 and T3 stop. T1 wants none of
it and goes on to 3/4. When T3 leaves, T1 gets **less**: with a zero demand
DRF has no population monotonicity (Theorem 9).

**Weights.** Two resources of 100. A wants (100, 50) with the weight 3, B
 wants (50, 100) with the weight 1.

```text
     exact               in integers    dominant share
A    (600/7, 300/7)      (85, 42)       6/7 = 3 × 2/7
B    (100/7, 200/7)      (15, 30)       2/7
```

The first resource is full. A gets `100 × 300 / 350 = 85`. B is next and gets
the 15 that are left, with the 30 that go with them.

**Writes and bytes.** 1 000 writes/s, 10 MB/s. A wants 1 000 writes/s of 2 kB,
 B wants 400 writes/s of 25 kB. The last column is the part of its work that
 each tenant can do with what it holds.

```text
     wants            two independent FairShares    DRF, in integers
A    (1000, 2 MB)     (600, 2 MB)     60 %          (714, 1 428 571)    71 %
B    (400, 10 MB)     (400, 8 MB)     80 %          (286, 7 150 000)    71 %
```

With independent resources A holds 0.8 MB/s that it cannot use, because it has
no writes for them, and B holds 80 writes/s that it cannot use.

### The clients of a tenant

The paper has no level below the user. sonnette runs DRF twice, as it runs
FairShare twice ([algorithms.md](algorithms.md), "Two levels"; D7, D18):

1. Between **tenants**. The wants of a tenant are, on each resource, the sum
   of the wants of its clients.
2. Inside the **tenant**, between its clients, with the tenant's shares as the
   capacities. Each has the weight of the clients that it stands for: 1 for a machine
   (D13, OQ-S39).

**Rounding** happens at both levels, so a client can get a bit less than its
 tenant even when it is the only one. In the example "Writes and bytes" above,
 the tenant A has (714, 1 428 571) and its only client gets (714, 1 428 000):
 the bytes of 714 writes.

**What it costs.** When the clients of a tenant all have the same mix of
 resources, they can use all of the tenant's shares. When their mixes differ,
 a part can stay unused. Example: the tenant's shares are (100, 50), its first
 client wants (100, 0) and its second (100, 100):

```text
first client     (66.7, 0)
second client    (33.3, 33.3)     and 16.7 of the second resource are unused
```

No other tenant gets these 16.7. How much it is in practice, on 120 random
groups per line (three tenants with eight clients each, half of the wants
fit):

| The mix of each client differs from its tenant's by up to | Used of the fullest resource |
|---|---|
| 0 % | 100 % |
| 20 % | 99.4 % |
| 50 % | 98.7 % |
| 100 % | 97.1 % |

It has no fixed bound: many clients that use only one resource can leave
almost nothing of it to a client that needs both. The alternative gives every
client the same part `x` of its wants as its tenant. It leaves nothing unused,
but it is not max-min fairness inside a tenant, so a group of one resource
would no longer behave as FairShare. OQ-S31 has the choice.

### In the allocator

For each entry (tenant, resource) of a request, when the resource is in a
group:

1. **Clean** the expired leases of every resource of the group, not only of
   the one that is asked.
2. **Build the wants of the requester**, one per resource of the group: from
   this request if it has an entry for the same tenant, else from the lease in
   the store, else zero. So the first entry of a request is already decided
   with the wants of all the others. The wants of the other clients come from
   the store.
3. **Share** at the two levels. In learning mode the grant is the `has`, as
   for any resource.
4. **Bound** the share by what is available on this resource, record, answer.

Consequences:

- **A request that names only some resources of the group** changes only their
  wants. The others keep the last known ones until their lease expires.
- **A release or an expiry on one resource** makes the wants on it zero. The
  tenant is then no longer stopped by it.
- **The grant is bounded on each resource apart** (OQ-S32). While shares move,
  a client can hold a vector out of proportion. It is in proportion again
  after three rounds.
- **Each resource keeps its own** capacity, lease length, refresh interval,
  learning mode and safe capacity (OQ-S33). A member that is not configured is
  not counted.
- **A group that changes.** `set_group` and `remove_group` keep the leases, and
  apply from the next decision. The shares are the new ones after three rounds,
  and the books of each resource stay within its capacity meanwhile, by step 4.
- **What an entry costs.** It reads the leases of every resource of the group.
- **Capacity.** A new capacity of one resource moves the shares on all of the
  group. The books of each resource stay within its own capacity, by step 4.

### Convergence

The argument of [algorithms.md](algorithms.md), "How fast the shares
converge", needs two facts: the share of a client depends on the wants, the
weights and the capacities only, not on who holds what; and on each resource
the shares add up to its capacity at most. DRF at two levels has both. So, for
each resource of the group:

1. In the first round the allocator learns all the wants of the group.
2. In the second, each client gets at most its share, on each resource.
3. In the third, what the others hold leaves room for the whole share.

**Three rounds**, or two if the wants were known. A round is one in which
 every client refreshes **every resource** of the group that it uses, which a
 `Client` always does: it sends all of them
 ([lease-protocol.md](lease-protocol.md), "Messages"). A prototype of the two
 levels and the bound agreed on 3 000 random groups with random orders of
 requests, and the allocator's property tests check it from any state that a
 random history leaves.

### Properties

The proofs of §6.2 assume users who always want more (§6). Here the wants are
bounded, so the arguments are given again. They are about the split between
tenants, with exact numbers.

- **Bottleneck** (§6.1, Theorem 1). Every tenant that does not have all it
  wants wants some of a resource that is full, and no tenant that wants some
  of that resource has a larger dominant share for its weight. The level never
  goes down: those who stopped before did so at a lower level.
- **Pareto efficiency** (§6.2, Theorem 3). It follows: such a tenant can get
  more only if somebody who uses its bottleneck gets less.
- **Sharing incentive** (§6.2, Theorem 4). A tenant has at least the dominant
  share `min(μ(i), w(i) / W)`, with `W` the sum of the weights. Until the
  level `1 / W` no resource can be full, because each tenant uses at most
  `w(i) / W` of it.
- **No envy** (§6.2, Theorem 5). A tenant that does not have all it wants
  could not do more with the shares of another one, scaled by their weights.
  If the other uses its bottleneck, its level is not higher, so it holds no
  more of the dominant resource. If not, it holds none of the bottleneck,
  which the tenant needs.
- **One resource**: max-min fairness.

Not properties of DRF, so nothing checks them: a tenant can get less when the
capacity goes up (resource monotonicity, §6.5), and when another tenant leaves
if some demand is zero (population monotonicity, §6.2, Theorem 9).

## Why the API already fits

| DRF needs | The API has |
|---|---|
| The demand of a tenant on every resource, at one moment | A request is a list of (tenant, resource, wants), and the allocator gets the whole list in one call |
| The notion of a user to be fair to | The tenant identifier, and the two-level split of [algorithms.md](algorithms.md) |
| Weights per user | The `Weights` trait |
| A share of a resource as a fraction of its capacity | `Quantity` can compare `a/b` with `c/d` without floating point |
| One capacity per resource | Yes |
| A grant per resource | The response is a list of grants, one per resource |

What a group adds, without changing an existing signature
([api.md](api.md), "`GroupAlgorithm`"):

- A second kind of algorithm, the trait `GroupAlgorithm`, which sees all
  resources of a group at once, and its default `Drf`. The `Algorithm` trait stays
  for a resource on its own. The paper itself has other policies for several
  resources: asset fairness (§5.1) and competitive equilibrium (§5.2).
- `Allocator::set_group`, which names the resources that are decided together,
  and `Allocator::remove_group`.

The messages, the client and the leases in memory do not change: the books of each
resource already have the wants per (tenant, client).

What must stay true for this to work:

- No API that takes a single resource per request.
- No `f64` in the algorithms or in the public types.
- No assumption in the client that one (tenant, resource) is granted alone:
  it applies a list of grants.
