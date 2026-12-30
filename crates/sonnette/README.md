# sonnette

Quotas for tenants whose work is spread over many machines.

A central **allocator** splits a fixed capacity, for example 100 writes per
second, between tenants. It hands out **leases**: a rate that one machine may
use for a limited time. Each machine runs a **client** that enforces its lease
locally with a token bucket, so admitting work costs no network call.

It is the design of Google's
[Doorman](https://github.com/youtube/doorman) and of the Global Admission
Control of
[DynamoDB](https://www.usenix.org/system/files/atc22-elhemali.pdf) (section 4),
as a library with no IO: you pass the time and the messages in, and you get
values back. It works with any transport, any runtime and any clock, and the
same inputs always give the same outputs.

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
assert!(client.try_acquire(now, &"shop", &"writes", 30));
assert!(!client.try_acquire(now, &"shop", &"writes", 1));
# Ok::<(), sonnette::ConfigError>(())
```

[`examples/quick_start.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette/examples/quick_start.rs)
goes on from there: two tenants, and an allocator that stops answering.

## The lease model

1. A client says how much it **wants** of each resource, and how much it
   **has**.
2. The allocator splits the capacity between the tenants, then the share of a
   tenant between its clients. With `FairShare`, what one does not want goes
   to the others.
3. It answers with a **grant**: a rate, how long it is valid, and when to ask
   again.
4. The client admits work up to that rate, and asks again well before the
   lease ends.
5. A lease that is not renewed ends by itself, and its capacity goes to the
   others.
6. A client without a lease **falls back** to what you chose: nothing
   (`Pessimistic`), all that it wants (`Optimistic`), or a safe rate that the
   allocator announced (`SafeCapacity`, the default).
7. A new allocator knows no lease. For one lease length it is in **learning
   mode**: a client gets back what it says it has, and a new client gets
   zero.

## What it does not do

- **No transport.** You send the messages. The feature `serde` makes them
  serializable.
- **No election.** You make sure that at most one allocator is active for a
  resource, and you create a new `Allocator` each time a process becomes the
  active one. See
  [which allocator is active](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/failover.md#which-allocator-is-active).
- **No timer and no thread.** You call `poll` when `next_poll` says so.
- **No storage.** The allocator keeps its state in memory.

## Features

| Feature | Adds |
|---|---|
| `serde` | `Serialize` and `Deserialize` on the messages |
| `testing` | The conformance suites of the traits, to test your own implementation |

## Design

Each mechanism comes from a source, and the design files say which:

- [Overview](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/overview.md)
- [The lease protocol](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/lease-protocol.md)
- [The algorithms](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/algorithms.md)
- [Failover and learning mode](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/failover.md)
- [Where sonnette departs from its sources](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/deviations.md)

## License

[Apache-2.0](https://github.com/PierreZ/sonnette-rs/blob/main/LICENSE).
sonnette ports algorithms from Doorman: see
[NOTICE](https://github.com/PierreZ/sonnette-rs/blob/main/NOTICE).
