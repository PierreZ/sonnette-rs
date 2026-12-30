# sonnette-sim

Test only. `README.md` says what a run is. A red seed is a finding: never skip
it, and never make a judge less strict to pass.

- `src/event.rs`: the event stream (`Registry`), in the state of the iteration,
  so it survives crashes. Its times are the times of the world: each process
  has a clock of its own, and a judge cannot compare two of them. The registry
  also has the plan, the demand that the clients read, the capacities and the
  weights that the allocator reads, and the first `seq` of a client that starts
  again (OQ-S26).
- `src/allocator.rs`: the process of the allocator. It takes the
  changes of its leases, so the stream has the books after each grant and each lease
  that is freed.
- `src/storage.rs`: the storage of the leases, with its faults. The allocator process then has
  a plain twin, because a `StoredAllocator` shows no decision whose save fails.
- `src/node.rs`: the process of a node of a tree, on both its sides.
- `src/client.rs`: the process of a client: ask, wait, apply, and do the work
  that the demand asks.
- `src/ring.rs`: the lists of allocators that the seed draws, and when they reach
  each process. `src/quotas.rs`: the client of one allocator, or that of a ring.
- `src/tree.rs`: who asks whom in a tree, and Doorman's scenario.
- `src/wire.rs`: the encoding of a message, with a checksum. Private.
- `src/oracle.rs`: the ideal shares, in exact fractions, with the range of
  whole units that rounding allows. `src/oracle/group.rs` has those of a group
  (DRF), with fractions of any size.
  `src/oracle/ring.rs` has the owner of a resource, and `src/oracle/tree.rs` the shares
  in a tree.
- `src/judge.rs` and `src/judge/fair.rs`: one judge per invariant
  (`judge::ALL`), and the numbers of the report (`Measures`). `src/judge/soon.rs` is what a
  campaign asks beside them.
  `src/judge/ring.rs` has those of a ring, and which list each process has.
  `src/judge/tree.rs` has those of a tree, and `src/judge/claim.rs` what a client
  says that it holds. `src/judge/stored.rs` follows what the
  storage can have, for all of them.
- `src/workload.rs`: the plan that the seed draws, and the driver of a run.
- `src/script.rs`: the moves that change a run, and how a seed mixes them. A new
  move goes to `Move::ALL`, and then every mixed campaign must reach it.
- `src/level.rs`: the fault levels, with the faults of moonpool. `src/faults.rs`:
  the faults that are aimed at the allocator.
- `src/moves.rs`: finds in the stream what a run did. `must_reach` in `src/lib.rs`
  has what a campaign must reach at each level.
- `src/system.rs`: the processes, and a campaign with its report.
- `src/bin/sonnette-campaign.rs`: many seeds of one level, and the event stream of one seed.
- `tests/steady.rs`, `tests/mixed.rs`, `tests/ring.rs`, `tests/tree.rs`, `tests/ring_tree.rs` and `tests/faults.rs`: the
  campaigns that CI runs.
- `tests/judges.rs`: each rule of each judge, on histories written by hand.
  A new rule needs one that is accepted and one that is refused.
  `tests/ring_judges.rs` has those of a ring, and its moves. `tests/tree_judges.rs`
  has those of a tree, with its oracle, and `tests/stored_judges.rs` those of stored leases.
  `tests/ring_tree_judges.rs` has those that need a ring and a tree.
- `src/planted.rs`: the bugs that are put in on purpose, one or more for each judge.
  `tests/campaigns.rs` has the bound of seeds within which each is caught. A new judge
  needs a new bug. The hooks are in the processes, and never in `sonnette-core` or `sonnette`.
- `tests/moves.rs`: the same for `src/moves.rs`.
- `tests/oracle.rs`: the oracle on the examples of the documentation, and
  against the algorithms of the core. `tests/groups.rs` does it for a group, and
  `tests/group_judge.rs` has the histories of a group for the judge `fair`.

Rules:

- A process reads the time from `ctx.time()` only, and only the event stream has
  the time of the world.
- Randomness comes from `ctx.random()` only. No `HashMap`, no thread, no wall
  clock. Only `sonnette-campaign`, outside the simulation, has a clock and the threads of moonpool. `select!` is the one of moonpool, whose order is a draw of the seed.
- The oracle and the judges use nothing of `sonnette`: they are a second copy of
  the rules.
- Only this crate depends on moonpool.
