# Rules of sonnette

- `sonnette-core` is **sans-IO**: no async, no threads, no network, no disk,
  no clock read (`Instant`, `SystemTime`), no randomness. The caller passes
  the time in; outputs are returned values.
- **Deterministic**: the same inputs give the same outputs. No `HashMap` or
  `HashSet` (clippy refuses them). No `f64` in the algorithms or in a public
  type.
- **The sources are the specification**: Doorman, the DynamoDB paper, the DRF
  paper. Do not invent a mechanism. The doc comment of every public item
  cites the source it implements or an entry of `docs/design/deviations.md`.
- A departure from a source goes to `docs/design/deviations.md`. A gap in the
  sources goes to `docs/design/open-questions.md`, with the decision taken.
  Change the design file in the same pull request as the code.
- `sonnette-core` knows nothing about Paros or moonpool. Only `sonnette-sim`
  depends on moonpool.
- One pull request per issue. **Conventional Commits** (`feat:`, `fix:`,
  `docs:`, `chore:`, `test:`): release-plz reads them.
- Only Pierre merges a release pull request.
- Stop and ask Pierre before changing sans-IO, the in-memory allocator state
  or the multi-resource API.

Checks before a push: `cargo fmt --all --check`, `cargo clippy --workspace
--all-targets --all-features -- -D warnings`, `cargo test --workspace
--all-features`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
--all-features`.
