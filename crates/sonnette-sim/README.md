# sonnette-sim

The simulation of sonnette under
[moonpool](https://github.com/PierreZ/moonpool). Test only, never published.

One allocator and three to eight clients run the code of `sonnette`, each in a
process of its own. They talk by datagrams on a simulated network, on
simulated clocks, all from one seed: the same seed gives the same run. The
processes keep nothing on a disk.

The design is in `docs/design/simulation.md`, and the properties that a run
must have are in `docs/design/invariants.md`.

## A run

The seed draws a plan: one or two resources shared by `FairShare`, two to four
tenants with their weights, the fallback mode of each client, and what each
client wants for each of its tenants. The total is from about a quarter to
three times the capacity.

There is one shape of demand so far, and no fault:

1. **Learning mode.** The allocator has just started, so it gives each client
   what it says that it holds, which is nothing.
2. **Steady.** Each client wants the same until the end of the run, which comes
   four refresh intervals after the resources are settled. It asks for leases
   and tries to do the work that its tenants want, above its limit too.
3. **The judges.** Each one is a pure function of the event stream, and a seed
   is green when every one accepts it.

| Judge | Checks |
|---|---|
| `books` | A grant is at most what the others leave of the capacity |
| `lease` | A client uses only leases that it was granted, and none that the allocator can count as free |
| `expiry` | Without a lease, only the fallback of the configured mode admits work |
| `limit` | A client admits no more than its limit and one burst |
| `learning` | Learning mode gives back what clients hold, and lasts as long as configured |
| `fair` | Clients ask in time, and hold their shares after three rounds |

The shares come from an oracle that computes them from the demand alone, with
no code of `sonnette`. The report of a campaign prints two numbers that no
judge refuses: the largest part of a capacity that was held, and the longest
time from the last change to fair shares.

Demand that changes and faults come with issues #22 to #24.

## Run it

```sh
cargo nextest run -p sonnette-sim
```

The runner draws the seeds, and no test names one. A failed test prints each
red seed with its cause. `system::replay` runs one seed again.
