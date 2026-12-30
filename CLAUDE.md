# Rules of sonnette

- `sonnette-core` is **sans-IO**: no async, no threads, no network, no disk,
  no clock read (`Instant`, `SystemTime`), no randomness. The caller passes
  the time in; outputs are returned values.
- **Deterministic**: the same inputs give the same outputs. No `HashMap` or
  `HashSet` (clippy refuses them). No `f64` in the algorithms or in a public
  type.
- **The sources are the specification**: Doorman, the DynamoDB paper, Dynamo, the
  DRF paper. Do not invent a mechanism. The doc comment of every public item has a
  line `Source:` with what it implements or an entry of
  `docs/design/deviations.md`: `scripts/check-sources.sh` prints those that have none.
- A departure from a source goes to `docs/design/deviations.md`. A gap in the
  sources goes to `docs/design/open-questions.md`, with the decision taken.
  Change the design file in the same pull request as the code.
- `sonnette-core` knows nothing about Paros or moonpool. Only `sonnette-sim`
  depends on moonpool.
- One pull request per issue. **Conventional Commits** (`feat:`, `fix:`,
  `docs:`, `chore:`, `test:`): release-plz reads them.
- Only Pierre merges a release pull request.
- Stop and ask Pierre before changing sans-IO, the in-memory allocator state as
  the default, the rules of stored leases (`docs/design/failover.md`, "Stored
  leases") or the multi-resource API.

Checks before a push: `cargo fmt --all --check`, `cargo clippy --workspace
--all-targets --all-features -- -D warnings`, `cargo test --workspace
--all-features`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
--all-features`, `scripts/check-sources.sh`.

## Working on an issue

- The order and the state of the work are in the tracking issue, #27. Start
  an issue only when everything it is blocked by is merged. Do that issue
  only: a problem that belongs to another one is a comment in the pull
  request, not a change.
- Branch from the latest `main`, named `<label>/<topic>` (`core/lease-store`).
  One pull request to `main`, with `Closes #N` and a Conventional Commit as
  its title: the title becomes the commit on `main`.
- Merge by squash, once both jobs of CI are green on the head and no review
  comment is open. Pierre approved this for the pull requests of the issues
  on 2026-12-30. Never merge a red or running one, nor a release pull request.
- Two issues can be in progress at once. When `main` moves, merge it into the
  branch; do not rebase or force-push. Conflicts are expected in the `mod` and
  `pub use` lists of `lib.rs` and `testing/mod.rs`: keep both sides, sorted.
- `docs/design/api.md` has the real signatures. Change it in the same pull request
  as the code.
- Take a dependency version in the root `Cargo.toml`
  (`[workspace.dependencies]`) and commit `Cargo.lock`.
- Property tests use `proptest`. Each trait has a conformance suite in
  `crates/sonnette-core/src/testing/`, which the default implementation runs
  and which has a test that a broken implementation is refused.
- The shell of CI is `nix develop`; plain `cargo` works too, because
  `rust-toolchain.toml` pins the version.
