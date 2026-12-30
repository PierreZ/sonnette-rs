# sonnette-core

The core of [sonnette](https://crates.io/crates/sonnette), global admission
control with capacity leases.

**Most programs should depend on `sonnette` instead.** It re-exports all of
this crate, with the default types filled in.

This crate holds:

- the state machines `Allocator` and `Client`;
- `Drf`, which shares several resources together;
- `Ring` for the owner of each resource among several allocators, and `RingClient` to
  ask them;
- `Node` for an allocator below another one, in a tree, and `RingNode` for one below a
  ring;
- `Machine` for the limit of one machine, from a usage percentage. A client checks it
  together with the quotas;
- the traits where projects differ, and a default implementation of each.

It has no async, no clock, no network, no storage and no randomness: the caller
passes the time in, and every output is a returned value. It depends on nothing by
default.

| Feature | Adds |
|---|---|
| `serde` | `Serialize` and `Deserialize` on the messages |
| `testing` | The conformance suites of the traits, as public functions |

[`examples/in_process.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette-core/examples/in_process.rs)
runs an allocator and three clients in one process, and
[`examples/multi_resource.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette-core/examples/multi_resource.rs)
shares two resources apart, then together. The design, and the source
of each mechanism, is in
[docs/design](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/README.md).

## License

[Apache-2.0](https://github.com/PierreZ/sonnette-rs/blob/main/LICENSE).
sonnette ports algorithms from Doorman: see
[NOTICE](https://github.com/PierreZ/sonnette-rs/blob/main/NOTICE).
