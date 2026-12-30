# A machine limit under the tenant quota

Built: the machine (#87), one acquire for both limits (#88), with an example,
`crates/sonnette/examples/machine_limit.rs`, and the simulation (#89,
[simulation.md](simulation.md), "Machines").

A tenant can be within its quota while the machine that serves it is full,
because several busy tenants landed there. Pierre asked for both limits
together, with a signal for a balancer, and for the machine's limit to come
from a **percentage of usage** that the program gives (2026-12-30).

This is a first version, small on purpose. "What was measured" says what it
costs, and [api.md](api.md), "Later work", what could replace it.

## The model

```text
 program: usage 87 % -> +---------+ -> should_rebalance, report -> balancer
                        | Machine |
                        +---------+
                             ^ is there room for this tenant?
 work of a tenant  ->   +--------+
                        | Client |  -> admitted, or the reason why not
                        +--------+
                          leases of the tenant
```

- The **client** holds the tenants' quotas, as today. Nothing changes there.
- The **machine** is a value of its own beside the client. The program
  creates one per machine, whatever the number of clients on it. It is
  sans-IO: it gets `(now, usage)` and never measures.
- One acquire asks both, and takes from both or from neither.
- sonnette **reports** and never moves anything.

The two layers are those of DynamoDB: the buckets of a partition and one
bucket for its node, checked together (ATC'22 §4.1.1), and a local layer kept
under the global one (§4.2). The node's bucket there is a fixed rate. A limit
that follows a measure is the idea of Dynamo's admission controller (SOSP'07
§6.5), which limits background work and not tenants. Neither gives a rule
from a percentage to a decision: D25 and OQ-S41.

## Usage

`set_usage(now, usage)` gives one number, in whole percent. It may be above
100. The number is only compared with thresholds, never multiplied, so what
it measures does not matter: CPU, disk, a rate over a maximum.

- **One number per machine.** With several (CPU and disk), the program gives
  the highest (OQ-S42).
- **It must stay high while work waits.** Work that is queued on a machine
  must show, or the machine looks free while it is still behind. A busy time
  does this; a rate of arrivals does not.
- **At regular intervals, longer than the measure takes to react.** Each call
  ends a **period**, over which the machine counts. With an average over one
  second that is seen half a second late, two seconds is a good interval.
- A call whose time is not after that of the last one changes nothing. The
  first period starts when the machine is created, so the same holds for a
  first call at that very time: there is no period to count over.

## The thresholds

The project sets two, and there is no default because no source has a value:

| Threshold | Example | At or above it |
|---|---|---|
| `signal` | 80 % | `should_rebalance` is true (§4.3: a node above a threshold percentage of its maximum reports candidates to move) |
| `limit` | 95 % | The machine limits what it admits |

`signal` is at most `limit`. Each one ends only when the usage is below the
threshold less a **margin** (5 points by default), so a usage that moves
inside the margin switches nothing. The margin is smaller than `signal`.

The signal has a second condition to end: the machine did not limit during
the period that just ended. Otherwise the limit itself would lower the usage
and take the signal back while tenants are still refused.

The margin does not help a machine whose normal usage is within the noise of
`limit`: each peak starts a new limitation. Keep `limit` above normal peaks.

## What the machine admits

**Below the limit: everything.** The quotas alone decide, as today. The
machine only counts what each tenant asks for.

**At the limit: half.** `set_usage` applies this rule (D25):

1. **The usage reaches `limit`.** The budget becomes half of the rate that the
   machine admitted in the period that just ended.
2. **It is still at `limit` or above at a later report.** The budget is halved
   again, each time.
3. **It is between `limit - margin` and `limit`.** The budget stays.
4. **It is below `limit - margin`.** The machine admits everything again.

**The budget is split between tenants** with `FairShare` and the project's
`Weights`, at each report:

- What a tenant **asked for** is what the machine admitted plus what the
  machine refused in the period. Work refused by the tenant's quota never
  reaches the machine and does not count.
- The **cap** of a tenant is its share of the budget if it wanted everything
  and the others wanted what they asked for. So a tenant that asks for little
  has room to grow, and one that was not seen before gets a cap in the same
  way when it first asks.
- A token bucket enforces each cap, with one second of burst (OQ-S8), empty
  when the limitation starts (OQ-S23). A tenant that first asks later finds
  the bucket as if it had been there since then, not an empty one: a tenant
  that asks rarely would otherwise be refused each time.
- Rates are in whole units per second, rounded down.

A cap is never below the tenant's equal part of the budget, for its weight.
The tenants that ask for the same as in the last period get the budget at
most, but for a few units of rounding. When several of them suddenly ask for
more, the sum of the caps can pass the budget until the next report: a cap
leaves room, and each tenant has its own.

It is `FairShare` and not any `Algorithm`, because the cap rests on max-min
fairness: with ProportionalShare a tenant that "wants everything" would take
the shares of the others.

The code does not call `FairShare` for each tenant, which would sort all the
demands each time. It sorts them once per report, and each cap is then a binary
search. The result is that of `FairShare` but for the rounding, and a test
compares the two.

### The cost of a piece of work

The caller gives it as one amount, beside what the work takes from the quotas.
A machine serves work that uses several resources, so no quota has the right
unit. Only the ratio between two pieces of work matters: 1 for each request is
a fair start, bytes are better when sizes differ. When tenants do about one
piece of work per second or less, count more units for each, 1000 for example,
because rates are rounded. A wrong cost skews the split
between tenants, and does not stop the machine from limiting.

### Promises, and what is not promised

- While limiting, a tenant whose rate fits in its equal part of the budget is
  not refused for a noisy one, once its bucket has filled.
- With a steady demand of `D` and a machine that can do `M`, what is admitted
  is at most `M` after `log2(D / M)` halvings, rounded up. The queue empties
  after that, and the halving goes on until the usage shows it.
- After a long queue the budget is very small, and small tenants are then
  refused too.
- Usage does **not** settle under the limit. With a demand that stays too
  high, the machine goes from everything to half and back. The balancer, or
  the clients that go elsewhere, end this.
- When other work alone fills the machine, sonnette's part goes towards zero
  and stays there until the usage is below `limit - margin`.

## What was measured

A script models a machine that does 1.0 of work per second, with a queue. The
usage is the busy part of the last second, so 100 % at most, with 2 % of
noise. Two tenants: a quiet one asks for 0.1, a noisy one for the rest. `limit`
is 95 %, the margin 5, over 270 s. The table
has seven of the nine cases that were run.

Three rules: **all** refuses everybody at the limit, as in the first sketch;
**half** is the rule above; **loop** replaces the halving by a proportional
controller, `budget × limit / usage` (§4.1.2 uses one, and does not give its
gains), with the same split.

| Report every / late | Demand | Work done: all, half, loop | Longest queue: all, half, loop | Quiet tenant admitted: all, half, loop |
|---|---|---|---|---|
| 5 s / 1 s | 1.1 | 55, 82, 97 % | 0.5, 0.5, 0.9 s | 50, 100, 100 % |
| 5 s / 1 s | 1.5 | 75, 87, 99 % | 2.5, 2.5, 11.6 s | 50, 100, 100 % |
| 5 s / 1 s | 3 | 74, 85, 100 % | 10, 12.5, **104 s** | 24, 83, 100 % |
| 1 s / 0.5 s | 1.1 | 73, 76, 97 % | 0.2, 0.2, 0.3 s | 67, 100, 100 % |
| 1 s / 0.5 s | 1.5 | 75, 86, 98 % | 1.0, 1.0, 3.0 s | 50, 100, 100 % |
| 1 s / 0.5 s | 3 | 86, 90, 99 % | 4.0, 4.5, **23 s** | 29, 73, 100 % |
| 1 s / 2 s | 1.5 | 64, 75, 95 % | 1.5, 1.5, 3.6 s | 43, 90, 100 % |

- **All** is simple, but it locks the quiet tenant out with the noisy one, and
  wastes up to 45 % of a machine that is asked for 10 % too much.
- **Loop** uses the machine best, but a usage that stops at 100 % says nothing
  about how far above it is. Each step then lowers the budget by 5 % only, and
  the queue grows for a long time.
- **Half** protects the quiet tenant, does more work than *all* in every case
  that was run, and its queue is at most one quarter longer.

So *half* is chosen. Its price against the loop is 9 to 23 points of work
done while the machine is overloaded, and nothing below the limit.

Reports that arrive faster than the measure reacts halve too often, as the
last row shows. With reports every 5 s the signal never went off during an
overload; with reports every second, it did in most cycles.

## Old and missing reports

| Case | What the machine does | Why |
|---|---|---|
| No report yet | Admits everything | The quotas still hold. Refusing would make the measure mandatory |
| Reports stop | Keeps its state: all is admitted, or the last caps stay | Loosening is wrong when the reports stop *because* the machine is overloaded; refusing all turns a lost measure into an outage |

No source has this case (OQ-S43). There is no timer: the report carries the
**age** of the usage, and the program decides. It can alert, or give a value
itself: `set_usage(now, Percent(0))` ends the limitation.

## The answer to an acquire

Admitted, or one reason. The reasons are checked in this order, and the first
one that applies is the answer:

| Reason | Meaning | What the caller can do |
|---|---|---|
| `NotInUse` | The client does not use one of the resources for this tenant | Fix the program: call `add` |
| `TooLarge` | A quota never admits this amount under the limit in force, which is not zero: it is more than the limiter holds. Also a sum that the quantity cannot express | Split the work |
| `TenantOverQuota` | A quota has not enough now, or its limit is zero | The tenant slows down. `next_available` says until when |
| `MachineBusy` | The quotas have room, the machine has not | Try another machine |

The quota comes first, as the partition's bucket comes before the node's
(§4.1.1): a tenant over its quota should slow down, not go elsewhere. No source
says what a refused caller is told (OQ-S44).

With several resources, the first reason in this order over all of them is the
answer. The machine is asked once, with the cost of the whole work. An amount
larger than the bucket of a cap is `MachineBusy`: the
limitation ends, so it is not `TooLarge`.

**A refusal charges nothing**: no token leaves any bucket, on either side. The
machine does count what it refused, because the split and the report need it.
A question (`next_available`) counts nothing.

`next_available` with a machine gives the latest of the two times, and `None`
when one of them never comes under the limits in force. The next usage report
can change it, as a response changes the quota's (OQ-S28).

## The report

Plain values, for a program that talks to a balancer. DynamoDB's node sends a
list of candidates chosen by throughput and size (§4.3). sonnette knows the
throughput only.

| Field | Meaning |
|---|---|
| usage, age | The last usage, and how old it is. Nothing before the first one |
| limiting | The machine limits now |
| rebalance | The same as `should_rebalance` |
| period | The length of the last complete period: the window of the counts below |
| tenants | For each tenant seen in that period, what was admitted and what the machine refused, in units of cost. The tenant that asked for the most is first; ties are in key order |

The order is by admitted plus refused: while the machine limits, the admitted
amounts are its own caps and no longer say who is heavy. A tenant that is
silent for a whole period leaves the list.

## The leases of a full machine

A tenant that is refused here still holds global capacity here, which its other
machines could use. The program sets `wants` (OQ-S10), so it moves the capacity
by telling the truth about where work is done:

- Count a piece of work in `wants` on the machine that finally **takes** it, or
  refuses it for quota. Do not count here what this machine refused as busy.
- Average over at least one refresh interval. The limitation comes and goes in
  a few seconds, and `wants` must not follow it.

The capacity is then on the other machines after three rounds (I7). A tenant
with no other machine keeps its `wants`: nobody else of this tenant can use
the capacity, but when the machine will stay full for long, lowering `wants`
gives it to other tenants.

Forgetting this is safe: capacity is unused, never exceeded.

## A fixed limit for one tenant

This needs nothing new. Give the tenant a resource of its own, whose capacity
is the fixed limit, and take from both in `try_acquire_all`.

**The catch:** `wants` on the shared resource must not be above the fixed
limit, or the tenant reserves capacity that it cannot use. Shared capacity 100,
tenant A fixed at 20 and asking for 100 from two machines, tenant B asking for
90 (run on the real allocator and clients):

| `wants` of A on the shared resource | A holds (shared) | A can use | B holds | Unused |
|---|---|---|---|---|
| 50 on each machine | 50 | 20 | 50 | 30 |
| 10 on each machine | 20 | 20 | 80 | 0 |

A machine does not know what the others ask for. It can set its `wants` on the
shared resource to at most its lease on the fixed one: these leases add up to
the fixed limit at most. This takes three more rounds.

A DRF group of the two resources is not a way around it. The fixed resource is
then the tenant's dominant one, so its share counts against it: A holds 16.7
and not 20 in this example, and B 83.3.

## Worked examples

The machine can do 1000 per second, `signal` 80, `limit` 95, margin 5, equal
weights, a report every 5 s.

**A noisy tenant beside a quiet one.** All are within their quotas: noisy asks
for 1400 per second, quiet for 100.

| Report | Usage | Budget | Cap of noisy | Cap of quiet | Admitted in the next period |
|---|---|---|---|---|---|
| 1 | 100 % | 1500 / 2 = 750 | 750 − 100 = 650 | 375 | 750 |
| 2 | 100 % (the queue empties) | 375 | 275 | 187 | 375 |
| 3 | 38 % | none | none | none | 1500 |

Quiet always gets its 100. Noisy gets `MachineBusy` for the rest, and the
balancer has known since report 1: noisy is first in the list. The signal
stays on at report 3, because the machine was limiting.

**Every tenant within quota on a full machine.** Four tenants ask for 300
each. At the limit the budget is 600 and each cap is 150: all are equal, so all
are refused half of their work, with `MachineBusy` and not `TenantOverQuota`.
In the model, over time, each gets 75 %, against 50 % if all is refused.

**Reports that stop.** At 100 %, budget 750, the reports stop. The caps stay at
650 and 375, for as long as it takes; the age in the report grows. Had they
stopped while the machine admitted everything, it would go on, within the
quotas. In both cases the program sees the age and can decide otherwise.

## What must stay true

[invariants.md](invariants.md), I10 and I11.
