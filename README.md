# sonnette

sonnette is a Rust library for global admission control with capacity
leases. A central allocator splits a fixed capacity between tenants whose
work arrives on many machines, by handing out time-limited leases. Each
machine enforces its leases locally, so admitting work costs no network call.

It is the design of Google's Doorman and of DynamoDB's Global Admission
Control, rebuilt as a sans-IO library that is tested by deterministic
simulation. It brings no protocol, no async runtime and no storage: you pass
the time and the messages in, and you get values back.

**Status:** v0.1, the first version. Until 1.0, a minor version can change the API.

It shares a capacity fairly between tenants, or several capacities together, with
Dominant Resource Fairness. It has a limit for a machine that is full, leases that can
survive a restart, and rings and trees of allocators for more than one can serve.

## Quick start

```rust
use sonnette::prelude::*;

let start = Nanos::from_secs(0);

// On one machine: 100 writes per second to share. A lease lasts 60 s, and a
// client asks again after 16 s.
let mut allocator = Allocator::new(start, EqualWeights);
let writes = ResourceConfig::new(
    100,
    Box::new(FairShare),
    NanosDuration::from_secs(60),
    NanosDuration::from_secs(16),
)?
// The very first allocator has no earlier leases to learn about.
.with_learning_mode_duration(NanosDuration::from_secs(0));
allocator.set_resource(start, "writes", writes);

// On each machine that does the work: this one works for the tenant `shop`,
// and would like 30 writes per second.
let mut client = Client::new("machine-1", ClientConfig::default());
client.add(start, "shop", "writes", 30);

// Your program carries the request and the response.
if let Some(request) = client.poll(start) {
    let response = allocator.on_request(start, &request);
    client.on_response(start, &response);
}

// Before each write. This asks nobody.
let now = Nanos::from_secs(1);
assert!(client.try_acquire(now, &"shop", &"writes", 30).is_ok());
assert!(client.try_acquire(now, &"shop", &"writes", 1).is_err());
# Ok::<(), sonnette::ConfigError>(())
```

Until the first release is on crates.io, depend on this repository:
`cargo add sonnette --git https://github.com/PierreZ/sonnette-rs`. The
[README of the crate](crates/sonnette/README.md) goes on from here: how to wire it into
a program, and when to use each part.

## The crates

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

## Examples

Run one with `cargo run -p sonnette --example <name>`:

| Example | What it shows |
|---|---|
| [`quick_start`](crates/sonnette/examples/quick_start.rs) | Two tenants share 100 writes per second, then the allocator stops answering: what each fallback mode does |
| [`service`](crates/sonnette/examples/service.rs) | The same with threads, messages and a real clock: how to wire the library into a program |
| [`multi_resource`](crates/sonnette/examples/multi_resource.rs) | Work that uses writes and bytes at once, shared apart and then together |
| [`machine_limit`](crates/sonnette/examples/machine_limit.rs) | Two tenants within their quotas, on a machine that is too small for both |
| [`stored_leases`](crates/sonnette/examples/stored_leases.rs) | A restart with and without a storage for the leases |
| [`ring`](crates/sonnette/examples/ring.rs) | Six resources on a ring of three allocators, and one allocator that leaves |
| [`tree`](crates/sonnette/examples/tree.rs) | Two regions below a root, and a tenant in both that gets one share |

`sonnette-core` has two of its own: `cargo run -p sonnette-core --example in_process`, and
`multi_resource`.

## Build and test

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --profile campaigns
cargo doc --workspace --no-deps --all-features
scripts/check-sources.sh
```

The profile `campaigns` is release code with the checks of a debug build. The simulation
takes about ten times as long without it. The last line needs `jq`, and checks that every
public item names its source. `nix develop` has everything.

To run the simulation on 500 new seeds with every kind of fault:

```sh
cargo run --profile campaigns -p sonnette-sim --bin sonnette-campaign -- run top 500
```

[sonnette-sim](crates/sonnette-sim/README.md) says what it checks and how to replay a seed.

## Releases

release-plz keeps a release pull request open with the next version and the
changelog, from the Conventional Commits on `main`. Merging it publishes
`sonnette-core` and `sonnette` at one version and tags `v{version}`.

## License

[Apache-2.0](LICENSE). sonnette ports algorithms from Doorman: see
[NOTICE](NOTICE).
