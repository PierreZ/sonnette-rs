# Algorithms

An algorithm decides how the capacity of one resource is split. Order of
work: Static and FairShare first, then ProportionalShare. None is a few
lines and comes with Static.

Several resources that are decided together have their own kind of algorithm:
Dominant Resource Fairness, in [dimensions.md](dimensions.md).

## The contract

Source: design.md:605-623; algorithms.md:3; algorithm.go:44.

Doorman runs the algorithm once per request, for the client that asks. The
algorithm sees the store (what every other client wants and has), the
capacity and the request, and returns the grant.

sonnette splits this in two parts (D1):

1. The **algorithm** is a pure function. It gets the capacity and the
   claims (wants and weight) of everybody, the requester included, and
   returns the **share** of the requester: what it should hold once
   everybody has refreshed. It does not look at what anybody has.
2. The **allocator** turns the share into a grant. For an algorithm that
   respects the capacity:

   ```text
   available = capacity − (sum of what the others have)
   grant     = min(share, max(available, 0))
   ```

   This is the last step of every branch of Doorman's FairShare and
   ProportionalShare (algorithm.go:120, 132, 180, 204, 239, 247, 291). A
   client "cannot get the capacity it has a right to" while others still
   hold it, and gets it one refresh later (algorithms.md:3; design.md:620).

   Doorman has no `max(…, 0)`. When the others hold more than the capacity
   it would grant a negative number. sonnette grants zero (D8).

None and Static do not respect the capacity: the allocator grants their
share as it is.

The "others" are the leases in the store that have not expired. The store
is cleaned before each decision ([lease-protocol.md](lease-protocol.md)).

### Weights

Doorman's algorithms know one kind of weight: a server that asks for a
group of clients counts for that many "subclients" and gets that many equal
shares (algorithm.go:38-39, 112-126, 227-233). sonnette uses the same
arithmetic with a weight per claim (D13). In v0.1 the weight of a tenant
comes from the `Weights` trait. A client inside a tenant weighs the number of
clients that it stands for, the `clients` of its request: 1 for a machine, more
for a node of a tree (D13, D23).
The default gives every tenant the weight 1.

### Rounding

Doorman computes in `float64`. sonnette computes in the caller's `Quantity`,
an integer by default, and rounds every division down (D5). So the shares
of an algorithm that respects the capacity never add up to more than the
capacity, and they can add up to a little less: fewer units than there are
claims.

## None

Source: algorithm.go:64-72; algorithms.md:17-27.

`share = wants`. The capacity means nothing.

```text
c0 wants 100   gets 100
c1 wants 10    gets 10
c2 wants 1000  gets 1000
```

## Static

Source: algorithm.go:74-84; algorithms.md:29-41.

`share = min(capacity, wants)`. Here the capacity is the most that **one
client** can get, not the total (algorithms.md:33).

```text
capacity 120
c0 wants 50   gets 50
c1 wants 200  gets 120
c2 wants 300  gets 120
```

## FairShare

Source: algorithm.go:86-206; algorithms.md:57-69; design.md:751-765.

If everybody can have what it wants, everybody gets it. If not, everybody
is sure of an equal share, and what is left by those who want less than
their equal share goes to the others, in equal parts, again and again until
nothing is left. This is **max-min fairness**: nobody can get more without
taking from somebody who has less or the same.

With weights, "equal" means in proportion to the weight.

### How sonnette computes it

Sort the claims by `wants / weight`, smallest first (ties by key, so the
result is deterministic). Then, for each claim in that order:

```text
share     = min(wants, remaining × weight / remaining_weight)
remaining = remaining − share
remaining_weight = remaining_weight − weight
```

starting with `remaining = capacity` and `remaining_weight` = the sum of
all weights. The share of the requester is the value at its own turn.

Each division rounds down, and the units it drops stay in `remaining` for
the claims that come later. So a share is never more than one unit below
the exact value, and it is above it by less than one unit per claim. Three
equal claims on a capacity of 11 get 3, 4 and 4.

### Examples

Doorman's two test vectors, capacity 120:

```text
algorithm_test.go:132-153        algorithm_test.go:109-130
c2 wants 10    gets 10           c2 wants 10    gets 10
c1 wants 50    gets 50           c1 wants 60    gets 55
c0 wants 1000  gets 60           c0 wants 1000  gets 55
```

Left: c2 takes 10, 110 are left for two, so 55 each; c1 wants only 50, so
c0 gets the last 60. Right: c1 wants more than 55, so both get 55.

With weights, capacity 100, A has weight 3 and B weight 1, both want 80:
A is first (80/3 < 80/1) and gets min(80, 100 × 3/4) = 75. B gets 25.

### Where Doorman's code is not max-min (OQ-P3, D6)

Doorman's `FairShare` hands out the leftover in **two rounds only**
(algorithm.go:139-204). With three levels of demand it stops early.
Capacity 100, five clients:

```text
            wants    Doorman's code    max-min
A             0          0               0
B            21         21              21
C            26.2       26.33           26.2
D           100         26.33           26.4
E           100         26.33           26.4
```

Doorman's result is not max-min, and C gets more than it asked for (the
last line of the function, algorithm.go:204, does not look at `wants`).
The numbers come from running the logic of algorithm.go:98-205 by hand and
by script. Doorman's own description asks for more: the leftover is shared
"in an iterative way" (algorithm.go:86-94), "in successive rounds"
(algorithms.md:69).

sonnette implements max-min as above and keeps Doorman's two test vectors,
which both agree with it. Pierre chose this: OQ-P3.

## ProportionalShare

Source: algorithm.go:208-293; algorithms.md:43-55.

Everybody is sure of an equal share. What is left by those who want less
goes to the others **in proportion to how much more each one wants**.

```text
equal(i)  = capacity × weight(i) / total weight

if total wants ≤ capacity, or wants(r) ≤ equal(r):
    share(r) = wants(r)
else:
    extra_capacity = sum over i with wants(i) < equal(i) of equal(i) − wants(i)
    extra_need     = sum over i with wants(i) ≥ equal(i) of wants(i) − equal(i)
    share(r) = equal(r) + (wants(r) − equal(r)) × extra_capacity / extra_need
```

Example (algorithms.md:47-53), capacity 120, equal share 40:

```text
c2 wants 10    gets 10
c1 wants 50    gets 40 + 10 × 30/970  = 40.31
c0 wants 1000  gets 40 + 960 × 30/970 = 69.69
```

It needs one pass over the claims; FairShare needs a sort
(algorithms.md:55, 69).

In integers, `equal(i)` rounds down, and the units that this drops must not
be lost. The equal shares add up to the capacity, so the two sums above are
also

```text
sure(i)        = min(wants(i), equal(i))
extra_capacity = capacity − sum of sure(i)
extra_need     = total wants − sum of sure(i)
```

sonnette computes them this way: a dropped unit is then extra capacity. A
share is less than two units below the exact value, and above it by less
than one unit per claim. The order of the claims does not matter.

One difference from the code: line 245 tests the total wants of the store
before the store has the new `wants` of the requester. sonnette uses the
new value (D14).

## Two levels: tenants, then clients (OQ-P4, D7)

Doorman shares a resource between clients. A tenant whose work arrives on
ten machines then gets ten times the share of a tenant on one machine.
sonnette's purpose is fairness between tenants, so it runs the algorithm
twice:

1. Between **tenants**: each tenant claims the sum of the wants of its
   clients, with the tenant's weight. The result is the tenant's share.
2. Inside the **tenant**: its clients share the tenant's share, each with
   the weight of the clients that it stands for: 1 for a machine (D13).

The allocator then bounds the share of the client by what is available, as
above. The bound is on the whole resource, not on the tenant.

Example, capacity 90, FairShare. Tenant X has two clients that want 60
each. Tenant Y has one client that wants 60.

```text
                 Doorman (per client)    sonnette (per tenant)
X, client 1            30                      22
X, client 2            30                      23
Y, client 1            30                      45
```

With a single tenant (or the unit type as tenant) step 1 does nothing and
the result is Doorman's. None and Static are applied to each client alone,
as in Doorman.

No source describes this step. It is the same idea as Doorman's subclients,
turned around: there a group of clients gets a larger share; here a group
of clients shares one.

## How fast the shares converge

Doorman says that "after one refresh cycle things should have converged"
(algorithms.md:3). The exact statement for sonnette, used by the simulation
([invariants.md](invariants.md), I7):

> If the wants, the set of clients, the weights and the capacity do not
> change, and no message is lost, then after **three rounds** every client
> holds exactly its share. A round is a time in which every client refreshes
> at least once. If the allocator already knows the current wants of every
> client, two rounds are enough.

Three refreshes of each client are three rounds when the clients take turns,
as they do with one refresh interval. They are not when one client refreshes
three times before the others ask at all: the others then get nothing until
it asks again.

Why. The share of a client depends on the wants only, not on who holds
what. In detail:

1. In the first round the allocator learns the wants. A client that asks
   before the others are known can get more than its share.
2. From then on every share is computed from the final wants. In the second
   round each client gets at most its share, so afterwards nobody holds more
   than its share.
3. The shares add up to the capacity at most. So in the third round, what
   the others hold leaves room for the whole share of each client, and it
   gets it.

Two rounds are not enough when the wants are new. Capacity 100, two clients
that both want 100, asking in the order c1, c2, c2, c1:

| Step | c1 has | c2 has |
|---|---|---|
| c1 asks | 100 | |
| c2 asks | 100 | 0 |
| c2 asks | 100 | 0 |
| c1 asks | 50 | 0 |
| third round | 50 | 50 |

A client that goes away without a release keeps its capacity until its
lease expires, at most `L` later (design.md:230). The rounds count from
there.

### Example: the capacity goes down

Capacity 100, two clients that each want 50 and have 50. The capacity
becomes 50. The share of each is now 25.

| Step | c1 has | c2 has | Note |
|---|---|---|---|
| Before | 50 | 50 | 100 is out, the capacity is 50 |
| c1 refreshes | 0 | 50 | available = 50 − 50 = 0 |
| c2 refreshes | 0 | 25 | available = 50 − 0 = 50, share 25 |
| c1 refreshes | 25 | 25 | available = 50 − 25 = 25 |

The first client to refresh drops to zero for one refresh interval. This is
what Doorman's arithmetic gives (OQ-S7).
