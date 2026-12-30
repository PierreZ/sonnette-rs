# sonnette

sonnette is a Rust library for global admission control with capacity
leases. A central allocator splits a fixed capacity between tenants whose
work arrives on many machines, by handing out time-limited leases. Each
machine enforces its leases locally, so admitting work costs no network call.

It is the design of Google's Doorman and of DynamoDB's Global Admission
Control, rebuilt as a sans-IO library that is tested by deterministic
simulation. It brings no protocol, no async runtime and no storage: you pass
the time and the messages in, and you get values back.

**Work in progress: nothing is published yet.**

| Crate | Content |
|---|---|
| [`sonnette`](crates/sonnette/README.md) | The library that a program depends on. Start with its README |
| [`sonnette-core`](crates/sonnette-core/README.md) | The sans-IO core: state machines, traits, default implementations |
| [`sonnette-sim`](crates/sonnette-sim/README.md) | The simulation under moonpool. Never published |

The design, and the source of each mechanism, is in
[docs/design](docs/design/README.md).

The [site](https://pierrez.github.io/sonnette-rs/) has the API
documentation, and [pages](https://pierrez.github.io/sonnette-rs/papers/)
that explain the papers behind sonnette: Dynamo, DynamoDB and Doorman. Its
source is [docs/site](docs/site/index.html).

## Try it

```sh
cargo run -p sonnette --example quick_start
```

One allocator shares 100 writes per second between two tenants, then stops
answering. The example shows what each fallback mode does.

```sh
cargo run -p sonnette --example service
```

The same with threads, messages and a real clock: how to wire the library into
a program.

```sh
cargo run -p sonnette --example machine_limit
```

Two tenants within their quotas, on a machine that is too small for both: what
each one is refused, and what a balancer is told.

```sh
cargo run -p sonnette --example multi_resource
```

Writes that use writes per second and bytes per second at once: what two
tenants get when the two are shared apart, then together.

```sh
cargo run -p sonnette --example ring
```

Six resources on a ring of three allocators, and one allocator that leaves: which
resources move, and what the machines notice.

## Build and test

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --profile campaigns
cargo doc --workspace --no-deps --all-features
```

The profile `campaigns` is release code with the checks of a debug build. The simulation
takes about ten times as long without it. To run many of its seeds, see
[sonnette-sim](crates/sonnette-sim/README.md).

## Releases

release-plz keeps a release pull request open with the next version and the
changelog, from the Conventional Commits on `main`. Merging it publishes
`sonnette-core` and `sonnette` at one version and tags `v{version}`.

## License

[Apache-2.0](LICENSE). sonnette ports algorithms from Doorman: see
[NOTICE](NOTICE).
