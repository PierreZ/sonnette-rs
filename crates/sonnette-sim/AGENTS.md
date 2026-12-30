# sonnette-sim

Test only. `README.md` says what a run is. A red seed is a finding: never skip
it, and never make a judge less strict to pass.

- `src/event.rs`: the event stream (`Registry`), in the state of the iteration,
  so it survives crashes. Its times are the times of the world: each process
  has a clock of its own, and a judge cannot compare two of them. The registry
  also has the plan, the demand that the clients read, and the first `seq` of a
  client that starts again (OQ-S26).
- `src/allocator.rs`: the process of the allocator. Its lease store tells
  what changes, so the stream has the books after each grant and each lease
  that is freed.
- `src/client.rs`: the process of a client: ask, wait, apply, and do the work
  that the demand asks.
- `src/wire.rs`: the encoding of a message, with a checksum. Private.
- `src/workload.rs`: the plan that the seed draws, and the driver of a run.
- `src/system.rs`: the processes, and a campaign with its report.
- `tests/steady.rs`: the campaigns that CI runs.

Rules:

- A process reads the time from `ctx.time()` only, and only the event stream has
  the time of the world.
- Randomness comes from `ctx.random()` only. No `HashMap`, no thread, no wall
  clock. `select!` is the one of moonpool, whose order is a draw of the seed.
- `src/judge.rs` and `src/oracle.rs` (issue #21) use nothing of `sonnette`.
- Only this crate depends on moonpool.
