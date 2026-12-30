# sonnette-sim

The simulation of sonnette under
[moonpool](https://github.com/PierreZ/moonpool). Test only, never published.

One allocator, a ring of two to four, or a tree of them, and three to eight
clients run the code of `sonnette`, each in a process of its own. They talk by
datagrams on a simulated network, on simulated clocks, all from one seed: the
same seed gives the same run. On half of the seeds without a tree the allocators
save their leases in a storage that outlives them, and that fails.

The design is in `docs/design/simulation.md`, and the properties that a run
must have are in `docs/design/invariants.md`.

## A run

The seed draws a plan: one to three resources, three to five
tenants with their weights, the fallback mode of each client, and what each
client wants for each of its tenants. The total is from about a quarter to
three times the capacity. A piece of work costs some of each resource, so what a
tenant wants of them moves together, and the heaviest one differs between
tenants.

On about half of the seeds, two or three resources are a group that is shared by
Dominant Resource Fairness (`Drf`), and a third one can be beside it.

On most seeds, some clients also have a machine that can do less than their
quotas allow, and that refuses work when it is full. Its usage reaches sonnette late,
and sometimes not at all.

There are six shapes of run:

- **Steady**: every resource is in a group or shared by `FairShare`, and each client wants the
  same until the end.
- **Mixed**: some resources have another algorithm, and a script drawn from the
  seed changes the run on its way. It has about half of 16 moves, in a random
  order: normal ones (spikes, tenants that arrive, leave or wake up, a new
  capacity), adversarial ones (huge wants, no capacity, an unknown resource,
  false claims, an extreme weight), and those of a nemesis (new weights, all
  clients at once, a tenant that leaves and comes back at one instant). Over a
  campaign, some seed must have made each of them.

- **Ring**: as mixed, on two to four allocators whose list changes one to three
  times. The list reaches each process late, and some allocators never hear that
  they are out.
- **Tree**: as mixed, on a tree of allocators with two or three levels.
- **Ring and tree**: both at once. The roots of the tree are the allocators of the ring,
  and a resource moves from one root to another while the nodes below serve it.
- **Doorman**: the scenario with which Doorman was measured, a tree of 13 allocators
  and 45 clients for half an hour, with or without its failures.

A campaign also has a level of faults:

- **Calm**: none.
- **Network**: messages that are lost, late, doubled or out of order, and splits
  between the allocator and some clients, often for longer than a lease.
- **Restarts**: processes that crash, stop or freeze, and a storage that fails or is slow. The allocator restarts on
  most seeds, often again while it is in learning mode.
- **Clocks**: each process has a clock that is up to 5 % wrong.
- **Top**: all of these, and each seed draws its own part of them.

The faults last 300 s. Then come the last moves of the script, without a fault.

A run goes like this:

1. **Learning mode.** The allocator has just started, with an empty storage or none,
   so it gives each client what it says that it holds, which is nothing unless it lies.
2. **The script**, which may start in learning mode. The clients ask for leases
   and try to do the work that their tenants want, above their limits too.
   Then nothing changes until the resources are settled, and for four refresh
   intervals more.
3. **The judges.** Each one is a pure function of the event stream, and a seed
   is green when every one accepts it.

| Judge | Checks |
|---|---|
| `books` | A grant is at most what the others leave of the capacity |
| `lease` | A client uses only leases that it was granted, and none that the allocator can count as free |
| `expiry` | Without a lease, only the fallback of the configured mode admits work |
| `limit` | A client admits no more than its limit and one burst |
| `learning` | Learning mode gives back what clients hold, and lasts as long as configured |
| `claim` | A client says that it holds what it holds, also to a new owner |
| `fair` | Once the faults are over, clients ask in time, and hold their shares after three rounds. A group is judged as a whole |
| `answer` | Each piece of work gets the answer that the quotas and the machine have to give, and a refusal takes nothing |
| `relief` | A machine that limits goes back under its limit in time |
| `owner` | Only the owner of a resource grants it, and one lease after the lists agree nobody has a lease of another one |
| `move` | A list that travels fast enough puts nothing out twice, and costs no client its lease. Below a node there is a little less time |
| `above` | In a tree, no lease outlives the one above it, and each allocator above counts a lease in use |
| `shortfall` | A node that got less is back within it when every child has asked, or after one lease |

With stored leases these judges also check each load, and that no answer leaves
before it is saved.

The shares come from an oracle that computes them from the demand alone, with
no code of `sonnette`. The report of a campaign prints numbers that no judge
refuses: the largest part of a capacity that was held, and the longest time from
the last change to fair shares. It also counts the seeds that made each move.

## Planted bugs

Each judge has a bug that it must catch (`src/planted.rs`): `tests/campaigns.rs` runs seeds with
the bug until the judge turns red, and that seed again without it, which must be green. The bugs
are in this crate only, and no seed draws one.

## Run it

The tests, with a few seeds of everything:

```sh
cargo nextest run -p sonnette-sim --cargo-profile campaigns
```

The profile `campaigns` is release code with the checks of a debug build. Without it the same
tests take about ten times as long.

Many seeds of one level (`calm`, `network`, `restarts`, `clocks`, `top`), on every core:

```sh
cargo build --profile campaigns -p sonnette-sim
target/campaigns/sonnette-campaign run top 500
```

It spreads the seeds over one allocator, a ring, a tree, and a ring with a tree. It prints the numbers
above, and fails on a red seed, or on a move that no seed made after three times as many seeds. `--minutes 20` at the end
starts no new seed after that time, and a file name after the seeds gets how many seeds made each move,
and whether the campaign must have one that does.

The runner draws the seeds, and nothing names one. A red seed is printed with its judges, its first
errors and its moves. To see its plan and every event:

```sh
target/campaigns/sonnette-campaign replay top <seed>
```

CI runs the tests on each pull request, 500 seeds of each level on `main`, and up to 10,000 of
each level every night.

## The last full campaign

On 2026-12-30, with 500 seeds of each level, 125 of each shape. No seed was red, and about 60 % of
the seeds of each level had a group.

| Level | Largest held / capacity | Longest time to fair shares | Longest time with two owners | Largest shortfall below the root | One level lower | Time on 4 cores |
|---|---|---|---|---|---|---|
| Calm | 200.0 % | 105 s | 112 s | 90.0 % | 83.4 % | 65 s |
| Network | 200.0 % | 239 s | 144 s | 100.0 % | 100.0 % | 90 s |
| Restarts | 190.5 % | 178 s | 166 s | 100.0 % | 100.0 % | 88 s |
| Clocks | 200.0 % | 227 s | 137 s | 98.9 % | 95.3 % | 80 s |
| Top | 200.0 % | 187 s | 122 s | 100.0 % | 100.0 % | 94 s |

The time to fair shares counts from the last change, with the leases that had to expire first. A
shortfall is next to the capacity of the root. These are the worst of a campaign, and differ from one to the next.
