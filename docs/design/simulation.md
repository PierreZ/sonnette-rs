# The simulation

`crates/sonnette-sim` runs the whole library under moonpool: one allocator, or
several on a ring, in a tree or both, and many clients, on a simulated network and simulated clocks,
from one seed. It is never published. It is the only crate that knows moonpool.

## moonpool, as Paros uses it

Paros names moonpool crates by their crates.io version and patches them to
one git commit in the root `Cargo.toml`:

```toml
[patch.crates-io]
moonpool-sim = { git = "https://github.com/PierreZ/moonpool", rev = "00d8ccbafcc7f38fc06e9b615907e6502e1ab030" }
```

with one such line per moonpool crate of the build (Paros `Cargo.toml`,
lines 28-38), and `moonpool-sim = "0.9.0"` in the simulation crate
(`crates/sim/election-sim/Cargo.toml`). sonnette does the same, with the
same commit. Only `sonnette-sim` depends on moonpool, so the patch never
reaches a published crate.

The features below were each checked in the source of that commit
(`crates/moonpool-sim/src`).

| Need | moonpool feature | Where |
|---|---|---|
| A process that loses its memory on restart | `Process`: a new instance on every boot | `runner/process.rs:52-71` |
| A driver that survives restarts | `Workload` | `lib.rs:24-31` |
| Allocator crash and restart | `Chaos::Attrition` with `prob_crash`; `FaultContext::reboot(ip, RebootKind::Crash)` | `runner/config.rs:201-216`; `runner/fault_injector.rs:613` |
| Network splits | `Chaos::Network` (partitions, clogs); `FaultContext::partition(a, b)` and `heal_partition` | `runner/config.rs:172-189`; `runner/fault_injector.rs:240, 391` |
| Lost, doubled, reordered and late messages | Datagram sockets (`bind_udp`) with datagram chaos: loss, duplication, reordering, lateness | `moonpool-core/src/datagram.rs:46-50`; `network/config.rs:47-57` |
| Clocks at different speeds | `Chaos::Clocks`: each process boot has its own `now()`, with a random origin and a rate error of up to 5 % (`ClockModel::MAX_RATE_ERROR_PPM = 50_000`) | `runner/config.rs:243-250`; `sim/clock.rs:1-37, 71-74` |
| Frozen processes | `Chaos::Pause` | `runner/config.rs:259-271` |
| A stream of events that survives crashes | `StateHandle` (`ctx.state()`) | `runner/context.rs:400`; `chaos/state_handle.rs` |
| The same seed gives the same run | `SimulationBuilder::check_determinism` | `runner/builder.rs:1580` |
| A window of faults, then a quiet tail | `chaos_duration` | `runner/builder.rs:1020` |

Two facts of the clock model shape the design:

- **Clocks cannot be compared.** A process reads
  `origin + (world time since boot) × rate` (`sim/clock.rs:11-20`). This is
  why a grant carries durations and not an expiry time (D2).
- **Workloads read world time; processes do not** (`sim/clock.rs:21`). So
  clients are processes, and the judges use world time.

## The conventions of a Paros simulation crate

Read `crates/sim/election-sim` of Paros (README.md, AGENTS.md, `src/`). It
is the smallest one and it judges leases and clocks. sonnette-sim follows
the same parts:

| Part | Paros file | In sonnette-sim |
|---|---|---|
| Processes, each in a group | `src/register.rs`, `src/candidate.rs` | `allocator.rs`, `node.rs`, `client.rs` (with its `machine.rs`) |
| One event stream, in the state of the iteration, stamped with world time | `src/event.rs` (`Registry`) | `event.rs` |
| The rules written a second time, with no crate under test | `src/truth.rs` | `oracle.rs` |
| Judges: pure functions of the event stream | `src/judge.rs`, `tests/judges.rs` (each judge on histories written by hand) | `judge.rs`, `tests/judges.rs` |
| Planted breaks: a bug put in on purpose that a judge must catch | `src/planted.rs`, `tests/campaigns.rs` | `planted.rs`, `tests/campaigns.rs` |
| Moves that some seed must reach, or the campaign fails | `src/lib.rs` (`MOVES`, `must_reach`) | `lib.rs` (`must_reach`), `script.rs` (`Move`), `moves.rs` |
| Fault levels | `journal-sim/src/level.rs` | `level.rs`, `faults.rs` |
| Phases: faults on, faults off, quiet tail | `src/workload.rs`, README "A run" | `workload.rs` |
| The runner draws the seeds; no test names one | `tests/campaigns.rs` | the same |
| A binary to run and replay seeds by hand | `src/bin/election-campaign.rs` | `src/bin/sonnette-campaign.rs` |

election-sim builds on Paros's `journal-sim` for its campaign and fault
levels. sonnette-sim has no such base: it uses `SimulationBuilder`
directly (`journal-sim/src/campaign.rs:230-254` shows how Paros calls it).

## The system

| Group | Count | What it runs |
|---|---|---|
| `allocator` | 1, or 2 to 4 on a ring, or a whole tree, or a ring with a tree below | An `Allocator`, or a `Node` below the root of a tree. It is created new at each boot, so each boot starts in learning mode. On half of the seeds without a tree it is a `StoredAllocator`: "Stored leases", below |
| `client` | 3 to 8, drawn per seed | A `Client` each, created new at each boot, with the same identifier and a new first `seq` (OQ-S26) |

The processes hold nothing on a disk of their own, so the fault engine may take any of them at any
time (`GroupFaults::Random`, `runner/shard.rs:51-56`).

Requests, responses and releases travel as datagrams on the simulated
network, so that moonpool's own loss, duplication, reordering and delay
apply to them. The encoding of a message is private to sonnette-sim
(OQ-S19).

Each process drives its state machine with its own clock (`ctx.time()`):
the client loop calls `poll`, sleeps until `next_poll`, applies responses,
and calls `try_acquire` for the work that the workload asks.

The allocator records what changes in its leases (`Allocator::take_changes`), and
the process keeps a second copy of the books from it. A response alone does not say
which leases expired, nor what the books were between two of its grants, and
I1 is about each grant.

Resources per seed: one to three (two or three on most seeds), each with a drawn capacity, algorithm
(FairShare on most seeds, ProportionalShare and Static on some), `L` and
`R`. Three to five tenants with drawn weights. Each client works for one or
more tenants, and uses every resource.

One piece of the work of a tenant costs a drawn amount of each resource, such as
writes and bytes, and each client has its own rate of pieces. So the wants of a
tenant move together, and the heaviest resource differs between tenants.

On about half of the seeds, two or three of the resources are a group
([dimensions.md](dimensions.md)), shared by `Drf` and judged together. A third
one is often beside a group of two, and is shared and judged alone. In a group:

- the capacities are 10^10 times larger, and so are the wants, so that the rounding
  that the judge has to allow stays far below 1 %;
- some tenants need nothing of one resource, so they go on when it is full;
- on half of the groups the clients of a tenant have different mixes, so the
  second level of DRF has something to decide.

The members of a group are configured with the algorithm `Static`, which the group
must not use (OQ-S33): it would give out more than the capacity.

## Machines

On seven seeds of ten, most clients have a machine under them
([machine-limit.md](machine-limit.md)), shared by all the tenants of the client.
The others have only their quotas (`machine.rs`).

The machine is a queue. A piece of work costs 1000 for each unit that it needs,
and at most what the machine does in one second. The machine can do from 0.3
to 1.5 times what the quotas let its client admit at the start, so many are full
while every tenant is within its quota. A restart of the client empties the
queue.

The usage is the part of the time that the machine was busy since the last
measure, on the clock of the client. It is measured every 2 to 5 s and reaches
sonnette up to half of that time later. On some machines a measure gets lost, an old
value comes again up to five times, or no report comes for up to eleven
measures. These are faults of the program and not of the network, so every
level has them, until the end of the run.

The thresholds are drawn: a limit from 70 to 95 %, a signal up to 29 points
lower, and a margin up to 10. Nobody moves work to another machine, and the wants do
not follow what a machine refuses: that is up to the program.

A few pieces of work also need a resource that the client never uses, so that all
the reasons of a refusal occur.

## The ring

The shape `Ring` has two to four allocators ([ring.md](ring.md)), and clients that are
`RingClient`s. The steady and the mixed shape have one allocator and plain `Client`s. The workload is that
of the mixed shape, on top of these (`ring.rs`):

- The seed draws the ring key of each resource, the same one for a group.
- It draws the first list, and one to three more. With each an allocator joins, leaves, does
  both, or gets another weight, and mostly some resource moves. Two of three lists come when
  everything is settled, and the others soon after the one before.
- Each process gets a list at a time of its own. Half of the lists travel within the safe time
  of [ring.md](ring.md), some of them as slowly as it allows, with the new owner as the last
  one. The others take up to two leases. So lists overlap, and processes skip some.
- On some seeds the list after a move brings back the one before it, and the allocators that had
  lost a resource never hear that it was away. The other one has mostly granted some of it by
  then: the case of OQ-S71.
- An allocator that is new may start only when its list reaches it. One that leaves may have
  crashed up to 30 s before, or never hear that it is out and go on.

The list and its way to the processes are the program's part (D12): shared memory, with
the delays of the plan. A process that starts gets the newest list. An allocator that missed
lists jumps to the one that it gets, and starts again what it still owns (OQ-S71). With stored leases,
"Stored leases" below has what is different.

The oracle has the owner of each resource by each list, with an MD5 that is not that of the
core (`oracle/ring.rs`).

## The tree

The shape `Tree` has a root and nodes below it ([tree.md](tree.md)), in two or three levels.
The workload is that of the mixed shape, on top of these (`tree.rs`):

- The seed draws the depth, the parent of each node and the server of each client. An
  allocator can have machines and nodes right below it.
- The interval halves at each level, and is never below the floor of 5 s. The lease is long
  enough for a client at the bottom to keep one through a refresh of every level.
- A node is one process with a `Node` in it. It is a client of its parent and an allocator for
  its children, with one clock for both. In the event stream it has two identifiers: that of
  an allocator, and 1000 more as a client.
- Every fault of "Faults" strikes every level. Restarts take the root and the nodes, and a
  split can cut a node from its parent or from the nodes below it.
- The capacity and the weights change at the root only. A client that starts again keeps its
  identifier and takes a new first `seq` (OQ-S26), and so does a node.

The shape `Doorman` is Doorman's own scenario (design.md:783-799; `simulation/scenario_five.py`
and `scenario_seven.py`): a root, three regions with three datacenters each, and 45 clients
that share a capacity of 500, for half an hour. It is there to have our numbers beside those of
Doorman ([tree.md](tree.md), "Shortfall"), and no fault of moonpool is on in it.

The oracle has two answers (`oracle/tree.rs`). Each **tenant** has the share of one flat
allocator. A **client** has at least its equal part of that, `min(wants, S / N)` less the
rounding of each level (OQ-S35). With `FairShare` and in a group it also has, up to
the rounding, what the splits of all the levels give it.

## Stored leases

On half of the seeds of every shape without a tree, the allocators save their leases
([failover.md](failover.md), "Stored leases"). The storage (`storage.rs`) is a
`MemoryStorage` in the state of the iteration, so it outlives every process, with the
faults of a database around it:

- Each call takes up to 20 ms, a part of it before its transaction and the rest after.
  So a restart can cut a save off on either side of the transaction, and a new owner
  can load while an answer of the old one is on its way.
- At the levels with restarts, 5 to 35 % of the saves fail, and twice as many loads. Half of
  them had been written, and the allocator cannot know it. As many calls are slow, up to 10 s:
  longer than the request timeout of a client. Up to two times per run, every call fails for as
  long as one and a half leases.
- It answers with an error, and never "answer anyway" or a start without a term. Both put a
  capacity out twice by design.

On half of these seeds a check of the storage is good for a while, between 0.5 and 3 s, and each
load is followed by a pause of twice that. The event `ResourceLoaded` comes at its end, when the
allocator starts to serve.

The allocator goes on answering during a load, and tries one that failed again after a
second. The requests that arrive during a save are decided together after it. It
reads its clock after the load.

`StoredAllocator` shows its decisions only when they are saved, and the judges need
those whose save fails or is cut off too. So the process gives the same calls to a plain
`Allocator`, records the decisions of that one, and compares the two after each
call. This also checks that a storage changes no decision.

In the event stream, `Granted` is the decision. With a storage the client can only have
the grant after `ResponseSent`. A load gives each lease, and then `ResourceLoaded` with the
term, the version of the list, and whether it is complete.

## The ring and the tree together

The shape `RingTree` has two to four roots on a ring and two to six nodes below them
([ring.md](ring.md), "With a tree"), in two or three levels. It is the two shapes above at once,
with nothing of its own but this:

- A node right below the roots is a `RingNode`, and a machine there is a `RingClient`. Those lower
  down are a `Node` and a `Client`, and know nothing of the ring.
- Only the roots and those right below them get the lists.
- The lists that travel within the safe time are mostly safe for the machines at the bottom too.
  Some are safe only for those that ask the roots.
- A split cuts a node from one of the roots, or a root from all that asks it.
- There is no storage: a node with stored leases does not exist.

## Workloads

There are six shapes of run (`workload::Shape`). In the **steady** one nothing
changes, below or above the capacity. In the **mixed** one the seed draws a
script before the run starts (`script.rs`): about half of the moves below, in
an order of its own, close enough that they overlap. The **ring** and the **tree** are the mixed one on
several allocators, the **ring tree** has both, and **Doorman** has a script of its own. A move that lasts keeps
its tenant or its resource for itself, so that what it restores at its end is
right.

The moves are an alphabet of operations with three kinds, as in Pierre's post
[Writing Rust FDB workloads that find
bugs](https://pierrezemb.fr/posts/writing-rust-fdb-workloads-that-find-bugs/).
Doorman's own simulation has random demand and spikes (design.md:767-787).

| Kind | Move | What it does |
|---|---|---|
| Normal | Spike | One tenant multiplies all its wants by 2 to 20 for a while |
| | Arrival | A tenant starts in the middle of the run |
| | Leave with release, leave without release | A tenant stops; without a release, its leases have to expire |
| | Wake-up | A tenant wants zero for three lease lengths, then more than its share |
| | Capacity up, capacity down | The capacity changes while leases are out |
| Adversarial | Huge wants | A client wants the largest number that there is. In a group, 2^58 of its heaviest resource, and as many times more of the others |
| | No capacity | A resource has a capacity of zero, for a while or for good |
| | Unknown resource | A client asks for a resource that the allocator does not know |
| | False claim, stale claim | A request says that the client holds what it does not hold, or what it said one request before. Half of them are told in learning mode, where the allocator believes them |
| | Extreme weight | A tenant weighs far more than the others |
| Nemesis | New weights | The weight of every tenant changes |
| | Herd | All wants triple, or fall to a third, at one instant, so that every client asks early at once |
| | Leave and come back | A tenant stops and starts again at one instant, with its release and its new request on their way together: the gap of OQ-S27 |

With `ProportionalShare` in a run, the largest wants are 200,000 and the
largest weight is 1,000, so that the exact fractions of the oracle fit in 128
bits. Without it they are the largest `u64` and 2^40. In a group the largest
wants are 2^58, so that the sum of a tenant fits in a `u64` too: a sum that is cut
off has another mix of resources, and DRF would rightly give other shares.

The demand is published in the state of the iteration, and the client processes
read it. A client tries to do all the work that its tenants want, above its
limit too. Most of the time a piece of work takes all its resources or none
(`try_acquire_all`), and otherwise each resource has work of its own.

The capacities and the weights are published too, and the allocator reads them
before each decision.

A run ends with a stable period: two lease lengths, in which the resources
settle and what was left silently expires, and then four refresh intervals.

## Faults

A campaign has a level (`level::Level`), as in Paros. Each of the first levels
has one family of faults, so that a red seed says what it takes.

| Level | Faults |
|---|---|
| Calm | None |
| Network | Lost, late, doubled, reordered and damaged messages, clogs and random splits; splits aimed at the allocator |
| Restarts | Crashes, clean stops and freezes of any process; restarts aimed at an allocator |
| Clocks | A clock for each process, up to 5 % wrong |
| Top | All of them. Each seed draws which ones it has; the clocks are always wrong |

| Fault | How |
|---|---|
| Allocator crash and restart | `Chaos::Attrition` strikes any process every 20 to 90 s. `faults::Crashes` aims at the allocator, often again while it is in learning mode, and stays away for up to 20 s. Sometimes a client then claims what it does not hold |
| Client crash and restart | The same two, less often aimed at a client |
| Network split between clients and the allocator | `Chaos::Network`, and `faults::Splits`: the allocator loses some clients or all of them, half of the time for longer than any lease |
| Lost, late, doubled, reordered messages | The datagram chaos of `Chaos::Network`, made ten times as frequent (30 % at most) and up to 20 s late: more than the request timeout and the shortest lease |
| Clocks at different speeds | `Chaos::Clocks` |
| A frozen client or allocator | `Chaos::Pause`, for up to 30 s |

A run with faults has three phases, as in Paros: faults on, for 300 s; faults
off while demand still changes (the last third of the moves of the script); a
quiet tail with stable demand. The event `FaultsEnded` says when moonpool has
stopped them. The clocks stay wrong in the quiet tail, and a process that was
down comes back in it.

## Judges

One per invariant of [invariants.md](invariants.md). Each is a pure
function of the event stream and the plan of the run. The stream is shared
memory of the simulation, outside the processes: it has what the clients and
the allocator did, in one order, so a judge can compare the two sides at every
event. An error names the event and its time.

`fair` speaks once the faults are over, because I7 needs that no message is lost.
The others speak during the whole run.

| Judge | Invariant |
|---|---|
| `books` | I1, T2.1 |
| `lease` | I2 |
| `expiry` | I4 |
| `limit` | I5 |
| `learning` | I6 |
| `claim` | I6.5 |
| `fair` | I7, I9 |
| `answer` | I10, I11.1 to I11.4 |
| `relief` | I11.5 |
| `owner` | O1, O4, OQ-S71 |
| `move` | O4, the safe case |
| `above` | T1, T3, D24 |
| `shortfall` | T2.4, the end of T4 |
| `replay` | I8. Covered by `check_determinism` |

The **oracle** computes, at each change of demand, the ideal share of each
client: max-min fairness with weights over tenants, then over the clients
of a tenant (and the matching rule for ProportionalShare and Static). It
is written in sonnette-sim with no code of sonnette-core. For a group it
computes DRF at both levels with fractions of any size, and the rounding of
[dimensions.md](dimensions.md), "In integers".

`fair` counts the rounds of a group as a whole. A change on one of its resources,
or one that is not settled, starts the rounds of all of them again.

`answer` and `relief` read the clock of the client from the stream, because the
rates of a machine are those of that clock. The rule from a usage to a budget is
in one function, `next_budget` in `judge/machine.rs`: with another rule, change that
one and the numbers of the histories in `tests/machine.rs`.

The report of a campaign prints the largest `held / capacity` seen
(invariants.md, I3) and the longest time from the last change to fair shares.
It also has that time without the wait for leases that had to expire first,
and each move with the number of seeds that made it. It says how much rounding
`fair` allowed in a group: a campaign with more than 1 % of the wants is red. It says if a run ended before `fair` had its three rounds: such a run
proves nothing about I7.

On a ring, `books` and `learning` judge each allocator apart, and learning mode counts from
the moment when it took the resource over. `fair` compares with the owner by the newest
list, once every client has that list. A new list makes a resource that moves new for its
new owner, so the client has to ask it at once.

With stored leases the same judges check more:

- `books`: the leases of a load are those that an owner had decided, at its last answer or later.
  A resource that was settled stays settled.
- `lease`: a client uses only grants whose response left, and no lease that a new owner does not
  count.
- `learning`: a load is complete only after a learning mode, and then there is none.
- `owner`: an allocator does not answer for what it decided after another one took the resource
  over, and no load is with an older list than that of the owner. The term says who took over
  last, because a load can take over first and be over last.
- `move`: nothing is out twice, however slow the list is. For the clients to keep their leases,
  the list still has to be fast, and the new owner has it when its load is over.
- `fair`: the rounds start when the owner has loaded the resource.

In a tree, `fair` needs three rounds for each level, in which every node asks too, and all
allocators have to run. It compares the machines of each tenant together, and then each machine.
`above` reads the clock of the node, because T1 is about that one.

With both, the rules of a ring are about the roots and those that ask them, and the capacity
of a resource is that of its owner. `fair` waits for every node and for the owner, and not for
the other roots. `move` has a bound for each level: below a node, a machine may lose its lease a
little earlier. It counts the lease of a node only while a machine below uses it, because a node
lets go of the rest.

The report has the longest time with two owners that clients asked, the slowest list
that did no harm and the fastest one that did, both as a part of the safe time.

Of a tree it has the largest `held / capacity` for each depth, the largest shortfall of a node
at each level next to the capacity of the root, and the longest time that one lasted.

## Planted bugs

A judge that never turns red proves nothing. So each one has at least one bug that is put in on
purpose (`planted.rs`, `Break`), and `tests/campaigns.rs` fails if its judge does not turn
red within a bound of seeds. The runner draws these seeds too. The first red seed runs again without
the bug, and must be green.

No bug is in `sonnette-core` or `sonnette`, and neither has a switch for one. A bug is an implementation of a
trait that breaks its contract, or the process around the library does something wrong. The
event stream stays honest: it has what each process said and did.

The last column is how many of 60 seeds the judge refused, on 2026-12-30.

| Bug | How | Runs | Judge | Red |
|---|---|---|---|---|
| `NoBound` | An algorithm that says that its shares need no bound | Mixed, Calm | `books` | 44 |
| `NoDriftMargin` | A client configured for clocks with no drift | Mixed, Calm | `lease` | 60 |
| `CountsFromArrival` | The lease in a response gets longer by the time since the request | Mixed, Calm | `lease` | 60 |
| `KeepsItsLimit` | A fallback policy that gives the capacity of the lease that expired | Mixed, Network | `expiry` | 58 |
| `PessimisticIsSafe` | A fallback policy that gives a pessimistic client the safe capacity | Mixed, Network | `expiry` | 47 |
| `NeverDropsTokens` | A limiter whose bucket has no size | Mixed, Calm | `limit` | 58 |
| `GrantsWhileLearning` | The allocator hears that a client with nothing has what it wants | Mixed, Calm | `learning` | 60 |
| `NeverLearns` | An allocator configured without learning mode | Mixed, Calm | `learning` | 60 |
| `SharePerClient` | The weight of a tenant grows with the number of its clients | Mixed, Calm | `fair` | 28 |
| `NeverEarly` | A refresh policy that does not see a change of demand | Mixed, Calm | `fair` | 49 |
| `AsksOnce` | A refresh policy that never asks again after an answer | Mixed, Calm | `fair` | 60 |
| `EachResourceAlone` | A group algorithm that shares each resource with `FairShare` | Mixed, Calm | `fair` | 29 |
| `AnswersBeforeTheSave` | The process sends its answers, and saves after that | Mixed, Restarts | `books` | 22 |
| `ForgetsAFailedSave` | The storage never writes what was in a save that failed | Mixed, Restarts | `books` | 33 |
| `LosesALease` | A complete load without its largest lease | Mixed, Restarts | `books`, `lease` | 55, 36 |
| `NeverPauses` | A check is good for 3 s, and a new owner serves at once after its load | Ring, Calm | `owner` | 1 |
| `ChargesARefusal` | Work that the machine refuses is taken from the quotas | Mixed, Calm | `answer` | 36 |
| `HalvesOnce` | A machine that limits hears of no other usage at its limit | Mixed, Calm | `relief` | 39 |
| `UsesAListLate` | A client uses a new list after its next answer, and so does a node | Ring, Calm | `owner` | 43 |
| | | RingTree, Calm | `owner` | 38 |
| `NewOwnerNeverLearns` | A new owner takes over with books that it calls complete | Ring, Calm | `move` | 6 |
| | | RingTree, Calm | `move` | 3 |
| `IgnoresAMissedList` | `Ring::moves` gets the old list under the number just before the new one | Ring, Calm | `owner` | 22 |
| | | RingTree, Calm | `owner` | 30 |
| `ForgetsWhatItHolds` | A node says to a root that it has nothing, when another root gave the lease | RingTree, Calm | `claim` | 55 |
| `OutlivesItsLease` | A node grants for the configured length | Tree, Calm | `above` | 60 |
| | | RingTree, Calm | `above` | 60 |
| `KeepsItsCapacity` | A node keeps its capacity when its parent gives it less | Tree, Calm | `shortfall` | 52 |
| | | RingTree, Calm | `shortfall` | 54 |

Some of them need a run whose allocators have a storage or have none, so the plan has that one.
`move` speaks only about calm moves with a fast list, so its bug takes the most seeds: it was red in
31 of 300 on the ring, and in 14 of 300 with a tree below. `NeverPauses` is rare too, 11 of 150 in a second run: the
earlier owner has to be asked again within the 3 s, with nothing to save. A bug with two rows must be caught in both.

## Moves that a campaign must reach

A judge that never sees a situation proves nothing about it. A campaign
fails if no seed did one of these. The mixed campaign without a fault asks for
each move of "Workloads", an early refresh, a claim that was forged, runs with
one, two and three resources, work admitted on several at once, and tenants
whose heaviest resource differs. It asks for a group, a resource beside one, and
tenants whose dominant resource in a group differs. It also asks for each answer of a client with a
machine, a full machine with every tenant within its quota, a quiet tenant that
is not refused beside one that is, a second report at the limit, the end of a
limitation, a signal without a limitation, and usages that are lost, frozen or
stop. The rest needs the faults, and the campaign at the level Top asks for all of it.

- the allocator restarted, also while it was in learning mode; a grant was
  given back in learning mode; a new client got zero in learning mode; learning
  mode ended with the books above the capacity
- a lease expired on a client; after that, a client ran in each fallback mode
- a request was lost; a response was lost; a request arrived twice; a response
  arrived after the next request
- a shrink window: a client held more than its booked capacity
- a client refreshed early because its wants changed
- an idle tenant woke up; a tenant left with a release; a tenant left
  without one
- the capacity went down while leases were out
- a client crashed and came back with the same identifier
- the network was split and healed, also after longer than a lease

With stored leases, at the levels with restarts:

- an allocator restarted with complete leases, and in the middle of a save
- a save failed and had been written, and one had not; a response was withheld
- a load failed
- a response left without a check of the storage

A campaign on a ring also asks for these: an allocator joined, left and got another weight;
a resource moved, and a group; a process skipped a list; an allocator that skipped one started a
resource again; an allocator went on without the newest list; a client asked an allocator that does not own the resource, and one that is
down; a client kept its lease through a move; two owners at once; and a list within the safe
time, also with an owner that started late. With a storage: a new owner took complete leases
over, and an old one found out at a save that it is replaced. A capacity that was out twice is too rare to ask
for, so the report only counts it.

A campaign on a tree asks for: two and three levels; machines beside nodes; a node that gave no
grant because it had no lease; a grant that was cut to the lease of its node; and a
shortfall. With restarts, the root and a node started again, and a node gave back in
learning mode what a child held.

A campaign on both asks for all of a ring and of a tree, and for these: a node with leases of
two roots; a list within the safe time of the machines at the bottom; and a resource that moved
while a node was listening after its start.

The lists within the safe time are asked for at Calm and Clocks only. They count when nothing
else happens close to the move, as for the judge `move`. With faults that was so on 0 to 4 of
125 seeds on the ring, and on 1 to 10 of 125 with a tree below.

`must_reach(level)` has the list of each level, `must_reach_on_ring` that of a ring,
`must_reach_on_tree` that of a tree, `must_reach_on_ring_tree` that of both, and `moves::reached` finds in
the event stream what a run did.

## Running it

Everything runs in the Cargo profile `campaigns`: release code with debug assertions and
overflow checks, as in Paros's root `Cargo.toml`. It checks what a debug build does, about ten
times as fast.

| When | What |
|---|---|
| Every pull request | The tests: a small number of seeds per campaign, and each planted bug |
| Every push to `main`, and by hand (`rust.yml`, job `campaigns`) | 500 seeds of each level, or 20 minutes for a level |
| Every night, and by hand (`nightly.yml`) | 10,000 seeds of each level, or an hour |

The last two run `sonnette-campaign`:

- `run <level> <seeds> [<file>] [--minutes <n>]` draws new seeds and spreads them evenly over the
  four shapes with a script: `Mixed`, `Ring`, `Tree` and `RingTree`. `Steady` has nothing that
  `Mixed` does not have, and `Doorman` is one scenario, so only the tests run these two. It fails on a red
  seed, and on a move that a shape must reach at that level and no seed made. The rarest ones happen on about 3 %
  of the seeds, so a shape that misses one gets as many seeds again, up to three times in all.
- `replay <level> <seed>` prints the plan and the event stream of a seed. The seed also says its shape
  (the rest of its division by four), so the report has to name nothing else.

A nightly run opens no issue: it fails, and its log names the seeds.
