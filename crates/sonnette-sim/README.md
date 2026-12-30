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
2. **Steady.** Each client wants the same until the end of the run, ten
   refresh intervals later. It asks for leases and tries to do the work that
   its tenants want, above its limit too.
3. **The judges.** Each one is a pure function of the event stream.

`tests/steady.rs` has the first check: at the end, each client holds what
`FairShare` gives for the wants. The judges of the invariants, demand that
changes and faults come with issues #21 to #24.

## Run it

```sh
cargo nextest run -p sonnette-sim
```

The runner draws the seeds, and no test names one. A failed test prints each
red seed with its cause. `system::replay` runs one seed again.
