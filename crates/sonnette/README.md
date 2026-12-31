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
assert!(client.try_acquire(now, &"shop", &"writes", 30).is_ok());
assert!(client.try_acquire(now, &"shop", &"writes", 1).is_err());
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

## Wiring it up

Your program runs two loops and brings the clock, the threads and the
transport.
[`examples/service.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette/examples/service.rs)
has all of it with threads and channels of the standard library.

**The allocator.** Pass each message that arrives to `on_request` or
`on_release`, and send back the response of `on_request`. Call `on_tick` now
and then if some resources go quiet: it frees memory and changes no decision.
`set_resource` and `set_weights` change a running allocator. `status` and
`for_each_lease` say who holds what, for your metrics.

**The client.** One loop asks for capacity:

1. Call `poll`, and send the request if there is one.
2. Wait until `next_poll`, or until a response arrives.
3. Pass the response to `on_response`, and start again.

Wake the loop after `add` and `set_wants`, because they can bring the next
request forward. When you `remove` a resource, send the release that it returns, and do not add
the same one again while that release can still arrive. For a pause, call
`set_wants` with zero.

**The work.** Call `try_acquire` before each piece of work. When it refuses, the
`Refusal` says why, and `next_available` says when to try again, to wait or to answer "retry after".
It reserves nothing, so call `try_acquire` again at that time.

| Question | Answer |
|---|---|
| Which clock? | A monotonic one, with any origin: `start.elapsed().into()`, where `start` is an `Instant` of the process. The clocks of two machines need not agree on the time, only run at about the same speed (`with_max_clock_drift`, 5 % by default) |
| Many threads? | Put the client in an `Arc<Mutex<_>>`. No call waits for anything, so the lock is held for a short time. Do not hold it while you send, wait or work |
| A send failed? | Call `on_send_failed` with the `seq` of the request, and the client backs off. If you do not know that it failed, do nothing: the request times out (`with_request_timeout`). A lost message is harmless |
| A client restarted? | Give it a new identifier, or a first `seq` above all those that it used before: `with_first_seq`, for example with the wall clock in nanoseconds |
| An allocator restarted? | Create a new `Allocator`, and keep its learning mode. Or save its leases: see below |
| Which format? | Yours. The feature `serde` derives `Serialize` and `Deserialize` on the messages |

## Work that uses several resources

One write can take from two limits, such as writes per second and bytes per
second. Configure each as a resource, `add` both to the client, and take from both
with one call. It takes from all or from none:

```rust
use sonnette::prelude::*;
use sonnette::Drf;

# let start = Nanos::from_secs(0);
# let mut allocator = Allocator::new(start, EqualWeights);
# for (resource, capacity) in [("writes", 1_000), ("bytes", 10_000_000)] {
#     let (lease, refresh) = (NanosDuration::from_secs(60), NanosDuration::from_secs(16));
#     let config = ResourceConfig::new(capacity, Box::new(FairShare), lease, refresh)?
#         .with_learning_mode_duration(NanosDuration::from_secs(0));
#     allocator.set_resource(start, resource, config);
# }
// Optional: share the two together, with Dominant Resource Fairness.
allocator.set_group(["writes", "bytes"], Box::new(Drf));

// 400 writes per second of 25 kB.
let mut client = Client::new("machine-1", ClientConfig::default());
client.add(start, "shop", "writes", 400);
client.add(start, "shop", "bytes", 400 * 25_000);
# let request = client.poll(start).unwrap();
# client.on_response(start, &allocator.on_request(start, &request));

// Before each write.
let now = Nanos::from_secs(1);
assert!(client.try_acquire_all(now, &"shop", &[("writes", 1), ("bytes", 25_000)]).is_ok());
# Ok::<(), sonnette::ConfigError>(())
```

Without `set_group` each resource is shared on its own, and a tenant can hold a part
of one that it cannot use, because it is short of the other. With `Drf` a tenant gets
the same part of its wants on every resource, and the tenants are compared by the
largest of their shares. For 1 000 writes/s and 10 MB/s:

| Tenant | Wants | On their own | With `Drf` |
|---|---|---|---|
| `events` | 1 000 writes/s of 2 kB | 600 writes/s: short of writes | 714 writes/s |
| `images` | 400 writes/s of 25 kB | 320 writes/s: short of bytes | 286 writes/s |
| Part of its work that each does | | 60 % and 80 % | 71 % and 71 % |

**Use a group** when the same work needs all the resources, tenants need them in
different proportions, and more than one of them can run out.

**Keep them independent**, which is the default, in the other cases:

- Different work uses them. In a group, a tenant that is short of one is slowed on
  the others too.
- Only one of them ever runs out. Then `FairShare` on that one is enough.
- All tenants need them in the same proportions. Then the same one is always short.

In a group, every client has to say what it wants of each resource, in the
proportions of its work: that is how the allocator knows what goes together. Pick
units so small that the wants are in the thousands, because shares are whole numbers.
A group of 1 000 writes/s is fine, one of 3 is not.

[`examples/multi_resource.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette/examples/multi_resource.rs)
goes from one to the other on a running allocator. The rules are in
[dimensions.md](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/dimensions.md).

## A machine that is full

Several tenants can be within their quotas on one machine that cannot do the
work of all. A `Machine` adds its limit under the quotas. Your program measures
how busy the machine is, in percent, and says so at regular intervals. One call
then checks both, and takes from both or from none:

```rust
use sonnette::prelude::*;
use sonnette::{Machine, MachineConfig, Percent};

# let start = Nanos::from_secs(0);
# let mut client = Client::new("machine-1", ClientConfig::default().with_fallback(Optimistic));
# client.add(start, "shop", "writes", 30);
// Ask for a rebalance from 80 % on, and refuse work from 95 % on.
let config = MachineConfig::new(Percent(80), Percent(95))?;
let mut machine = Machine::new(start, config, EqualWeights);

let now = Nanos::from_secs(5);
machine.set_usage(now, Percent(87));

// This write takes 1 from the quota, and costs the machine 1.
match client.try_acquire_on(now, &mut machine, 1, &"shop", &[("writes", 1)]) {
    Ok(()) => { /* do the write */ }
    Err(Refusal::TenantOverQuota) => { /* the tenant slows down */ }
    Err(Refusal::MachineBusy) => { /* try another machine */ }
    Err(refusal @ (Refusal::NotInUse | Refusal::TooLarge)) => return Err(refusal.into()),
}

if machine.should_rebalance() {
    // The heaviest tenant is first. Moving work is up to you.
    let report = machine.report(now);
    println!("{:?}", report.tenants);
}
# Ok::<(), Box<dyn std::error::Error>>(())
```

A machine at its limit admits half of what it did, and half again at each report
that is still at the limit. The tenants share that fairly, so a quiet one is not
refused because of a noisy one.
[`examples/machine_limit.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette/examples/machine_limit.rs)
shows it with a balancer, and
[the design](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/machine-limit.md)
says what to measure and how often.

## Leases that survive a restart

A new allocator learns for one lease length, and a new client gets nothing until
then. If that is too long, save the leases:

1. Implement `LeaseStorage` for your database: an `async` `load` and `save`. Its
   documentation has the contract, and `testing::lease_storage` checks it (feature
   `testing`).
2. Use a `StoredAllocator` in place of the `Allocator`, and `load` each resource. It
   saves what changed before it answers. Each answer waits for one round trip to the
   storage, also when nothing changed, so pass requests in batches to `on_requests`.
   `with_check_validity` skips it for a short time after a check. The price is a pause of
   twice that time after each load, in which nothing is granted.
3. Decide what a failure means. By default nothing is answered that is not saved, and
   nothing starts that is not loaded. Your storage can say otherwise, at each call.

[`examples/stored_leases.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette/examples/stored_leases.rs)
shows a restart with and without a storage. The rules are in
[failover.md](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/failover.md#stored-leases).

## One resource, many allocators

One resource can have more clients than one allocator can serve, or clients in
several regions. Then put allocators in a tree. The **root** has the capacity. A
**leaf** near the clients is a `Node`: an allocator for them, and a client of the
root. What it may give to a tenant is a lease from the root.

```rust
use sonnette::prelude::*;
use sonnette::{Node, NodeConfig};

# let start = Nanos::from_secs(0);
// The same configuration on every allocator, but for the refresh interval:
// 10 s at the root, and half of it one level below.
let config = |level| {
    let (lease, refresh) = (NanosDuration::from_secs(60), NanosDuration::from_secs(10));
    let config = ResourceConfig::new(100, Box::new(FairShare), lease, refresh)?;
    Ok::<_, sonnette::ConfigError>(config.at_level(level))
};
let mut root: Allocator<&str, &str, &str> = Allocator::new(start, EqualWeights);
root.set_resource(start, "writes", config(0)?);
let mut leaf: Node<&str, &str, &str> = Node::new(start, "leaf-1", NodeConfig::default());
leaf.set_resource(start, "writes", config(1)?);
# Ok::<(), sonnette::ConfigError>(())
```

Pass the requests of the clients to the leaf's `on_request`, as for an
`Allocator`. Send what its `poll` returns to the root, and pass the answer to its
`on_response`, as for a `Client`. The clients do not change. The first answer to a
tenant that is new in a leaf has no grant, and the client asks again by itself.

**When it helps.** The root gets one entry for each tenant and leaf, however many
machines are behind it. So a tree pays off when a tenant has many machines on the
same leaf. If each tenant has one machine only, it saves almost nothing. If you have
many resources with few clients each, give each allocator some of the resources
instead, with [a ring](#many-resources-many-allocators). The two go together: when the roots are the allocators of a `Ring`, a leaf is a
`RingNode`, which asks the root of each resource.

**What it costs.**

- Shares settle later. With steady demand and no lost message, it takes at most three
  times the sum of the refresh intervals, plus the time of the messages: 45 s for 10 s
  and 5 s, against 15 s for one allocator with 5 s.
- The root can lower a leaf below what the leaf has given out. Until the clients of
  the leaf have asked again, more than the capacity can be in use, and one of them can
  get nothing for one refresh interval. If messages are lost, this ends at the latest
  after one lease length.
- A tenant gets the same share as from one allocator, but the split between its
  machines can differ when some of them want little. The root knows the sum and the
  number of the machines behind a leaf, not what each one wants.
- A `Node` keeps its leases in memory only. The root can be a `StoredAllocator`, but a
  node that restarts learns its leases again from its clients.

**How to choose the times.** Start with the refresh intervals, from the bottom. A
client waits at least 5 s by default, so 5 s is a good interval for the lowest
allocators. Double it at each level above. `at_level` does the same from the root
down. Then choose one lease length for all levels, and check what is left of it for a
client: at each level take 90 % of it, for the drift of the clocks, and subtract the
refresh interval.

| Levels of allocators | Refresh intervals, from the root | Lease length | Left for a client |
|---|---|---|---|
| 2 | 10 s, 5 s | 60 s | 35 s |
| 3 | 20 s, 10 s, 5 s | 60 s | 14 s |
| 4 | 40 s, 20 s, 10 s, 5 s | 60 s | nothing: too short |
| 4 | 40 s, 20 s, 10 s, 5 s | 120 s | 20 s |

What is left is the time that a lost message or a restart may take before clients
fall back. A longer lease gives more of it, but the capacity of a machine that dies
stays reserved for longer.

[`examples/tree.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette/examples/tree.rs)
has two regions, and a tenant with machines in both that gets one share. The rules are
in [tree.md](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/tree.md).

## Many resources, many allocators

When one allocator has too many resources, spread them over several with a `Ring`.
Each resource has one owner. Every process finds it alone, from the same list of
allocators, without a message. Each machine has a `RingClient`, which asks the owner of
each resource.

```rust
use sonnette::prelude::*;
use sonnette::{Ring, RingClient, SavedResource};
use std::num::NonZeroU16;

// Every allocator knows all the resources, because it could own any of them.
const RESOURCES: [&str; 3] = ["orders", "users", "carts"];
# let now = Nanos::from_secs(0);
# let config = || {
#     let (lease, refresh) = (NanosDuration::from_secs(60), NanosDuration::from_secs(10));
#     ResourceConfig::new(100, Box::new(FairShare), lease, refresh)
# };
# let mut allocator: Allocator<&str, &str, &str> = Allocator::new(now, EqualWeights);

// The same lists everywhere: a version, and the allocators with their weights.
let one = NonZeroU16::MIN;
let ring = Ring::new(1, [("a1", one), ("a2", one), ("a3", one)]);
let next = Ring::new(2, [("a1", one), ("a3", one)]);
# let mut client: RingClient<&str, &str, &str, &str> =
#     RingClient::new("machine-1", ClientConfig::default(), ring.clone());

// On the allocator `a1`, when the next list arrives. First give up, then take over.
if let Some(moves) = ring.moves(&next, &"a1", RESOURCES) {
    for resource in &moves.given_up {
        allocator.give_up(resource);
    }
    for resource in moves.gained {
        allocator.take_over(now, resource, config()?, SavedResource::default());
    }
}

// On each machine, a little later. It keeps its leases, and work goes on.
client.set_ring(now, next);
while let Some((owner, request)) = client.poll(now) {
    // Send the request to `owner`. The answer goes to `on_response`.
}
# Ok::<(), sonnette::ConfigError>(())
```

**When it helps.** You have many resources, for example one for each table or each
customer. When an allocator joins or leaves, only the resources that it gains or had
move.

**When it does not.** One very large resource stays on one allocator, whatever the ring
does: use [a tree](#one-resource-many-allocators) for it. With few resources the split is
uneven: three allocators can well have six, two and none of eight. And a client sends a
request to each allocator that owns something it uses. So if every client uses many
resources, each allocator gets as many messages as before, only shorter ones.

**What your program provides.** The library does not find out that an allocator is dead,
and tells nobody. You decide who is in the list, and bring it to every process:

1. **The version goes up by exactly one with each new list**, and one version is one
   list. An allocator that sees a gap has missed a list, and starts all its resources
   again, in learning mode. So do not use a number that also counts other changes.
2. **A new allocator runs, and has the list, before the clients get it.** In general
   give a list to the allocators first, then to the clients.
3. **A new list reaches every process within a limit**, counted from the first one that
   has it. The limit depends on the lease length and the refresh interval:

   | Lease length | Refresh interval | Every process has the list within |
   |---|---|---|
   | 60 s | 10 s | 32 s |
   | 60 s | 16 s | 21 s |
   | 60 s | 20 s | 13 s |
   | 120 s | 30 s | 46 s |

   Beyond it, two allocators can each grant the whole capacity of the same resource, and
   clients can lose their leases for a while.
4. **An allocator that cannot learn the current list stops.** One that is cut off from your
   lists, but not from its clients, would go on granting what it no longer owns.
5. **An allocator that leaves stops after it has the new list, or before anybody has it.**
   Do not take one out for a short outage: if it is back within the lease length, that
   costs less than two moves.
6. **Every allocator has the same configuration of every resource**, for the day it
   becomes the owner. An allocator that starts gets the current list first, and calls
   `take_over` for each resource of which `Ring::owner` says that it is the owner.

**What a move costs.** The new owner is in learning mode for one lease length. The
machines that have a lease keep it, and a new one gets nothing until then. To avoid that,
save the leases, as in [Leases that survive a restart](#leases-that-survive-a-restart). On a `StoredAllocator` the
order for a new list is `give_up`, then `set_list_version`, then `set_resource` for what
is gained, then `load`.

An identifier of your own type implements `RingKey`, which gives its bytes. The resources
of a group (`set_group`) must have the same ring key, because one allocator has to decide
on all of them.

[`examples/ring.rs`](https://github.com/PierreZ/sonnette-rs/blob/main/crates/sonnette/examples/ring.rs)
has three allocators, and one that leaves. The rules, and how the limits come about, are
in [ring.md](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/ring.md).

## What it does not do

- **No transport.** You send the messages. The feature `serde` makes them
  serializable.
- **No membership.** You decide which allocators are in a ring, and bring the list to
  every process.
- **No election.** You make sure that at most one allocator is active for a
  resource, and you create a new `Allocator` each time a process becomes the
  active one. See
  [which allocator is active](https://github.com/PierreZ/sonnette-rs/blob/main/docs/design/failover.md#which-allocator-is-active).
- **No timer, no thread and no lock.** You call `poll` when `next_poll` says
  so.
- **No measure of a machine, and no move of work.** You give the usage, and you
  get a report for your balancer.
- **No guess of the demand.** You say what a client wants, with `set_wants`.
- **No database.** The allocator keeps its state in memory. To save it, you
  implement a storage: see [Leases that survive a restart](#leases-that-survive-a-restart).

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
