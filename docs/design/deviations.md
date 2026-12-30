# Deviations from the sources

Each entry: what the source does, what sonnette does, and why. Departures
for sans-IO, determinism or Rust idioms need no more reason than that.
Departures in behaviour have one.

When an implementation departs from a source in a way that is not here, it
adds an entry in the same pull request.

| # | Kind | Subject |
|---|---|---|
| D1 | sans-IO | No goroutines, no gRPC, no clock reads |
| D2 | behaviour | A grant carries durations, not an expiry time; `has` is a capacity |
| D3 | behaviour | The client counts the lease from its request and shortens it for clock drift |
| D4 | behaviour | Requests and responses carry a sequence number |
| D5 | determinism | Integer quantities, rounded down |
| D6 | behaviour, OQ-P3 | FairShare is max-min fairness, not Doorman's two rounds |
| D7 | behaviour, OQ-P4 | A tenant level above the clients |
| D8 | behaviour | A grant is never negative and never above `wants` |
| D9 | Rust idiom | No resource templates, no globs |
| D10 | behaviour | A token bucket that never blocks |
| D11 | sans-IO | The client finds failures and expiries by itself |
| D12 | sans-IO | No election and no discovery in the core |
| D13 | Rust idiom | Weights instead of subclients |
| D14 | behaviour | ProportionalShare tests the overload with the new `wants` |
| D15 | Rust idiom | Time is not in whole seconds |
| D16 | determinism | Leases are visited in key order |
| D17 | behaviour | Learning mode includes its last instant |
| D18 | behaviour, OQ-S31 | DRF runs between tenants, then between the clients of a tenant |
| D19 | behaviour | One weight per tenant in DRF, not one per resource |
| D20 | behaviour, OQ-P4 | A node of a tree asks per tenant |
| D21 | behaviour | A node without a lease gives no grant, and listens before it asks |
| D22 | Rust idiom | The algorithm of a node comes from its configuration, not from its parent |
| D23 | behaviour | A node counts only the clients that want something |
| D24 | behaviour | The end of a lease never goes back |
| D25 | behaviour, OQ-S41 | The machine's limit follows a usage percentage, not a fixed rate |
| D30 | determinism | The tokens of a ring are computed, not drawn |
| D31 | behaviour | One owner per resource in a ring, no replicas |
| D32 | behaviour | A client of a ring asks each owner on its own |
| D33 | behaviour, optional | Leases can be saved, in a storage that the program implements |
| D34 | behaviour | A grant is a rate, and an empty bucket asks for nothing |
| D35 | behaviour | Capacity that was not used is lost after one second |
| D36 | behaviour, to be decided in #128 | What has no grant yet waits for the refresh interval of the leases held |

## D1. No goroutines, no gRPC, no clock reads

**Source.** The Doorman server and client are goroutines that call
`time.Now()`, hold locks and talk gRPC (server.go:590-609, 726-811;
client.go:216-278; store.go:161, 170).

**sonnette.** `Allocator` and `Client` are plain values. Each method takes
the time as an argument and returns its outputs. The algorithm is a pure
function that returns a share; the allocator bounds it by what is available
([algorithms.md](algorithms.md), "The contract"). In Doorman each algorithm
does both and writes to the store itself.

**Why.** The brief fixes sans-IO. Splitting the share from the bound makes
an algorithm testable against a reference without a store.

## D2. A grant carries durations

**Source.** A lease has an `expiry_time` in seconds since the epoch
(doorman.proto:20-26). The request sends back the whole lease as `has`
(doorman.proto:33).

**sonnette.** A grant has a `lease_length`. Each side computes an expiry on
its own clock. `has` is only the capacity.

**Why.** An expiry time means something only if the allocator and every
client agree on the time. The brief asks for clocks that run at different
speeds, and the simulator gives every process its own clock with its own
origin ([simulation.md](simulation.md)). The server reads only the
capacity of `has` (server.go:766), so nothing is lost.

## D3. The client counts from its request and shortens the lease

**Source.** Nothing. Doorman trusts synchronized wall clocks.

**sonnette.** The client's lease starts when it produced the request, not
when the response arrived, and lasts `L × (1 − ρ) / (1 + ρ)`, where `ρ` is
`max_clock_drift` ([lease-protocol.md](lease-protocol.md), "Time").

**Why.** It is the only way to keep "a client never uses a lease that the
allocator has freed" (I2) with a slow network and drifting clocks. Counting
from the arrival of the response would add the whole network delay to the
client's lease.

## D4. Sequence numbers

**Source.** Doorman pairs a response with its request through gRPC.

**sonnette.** A request has a `seq` that the response repeats. The client
applies only the response to its latest request.

**Why.** With plain messages that can be lost, doubled or reordered, the
client must know which request a response answers: D3 needs the send time
of that request, and an old response must not replace a newer grant.

## D5. Integer quantities, rounded down

**Source.** Capacities are `float64` (doorman.proto:25, 34; algorithm.go).

**sonnette.** Algorithms use the `Quantity` trait, `u64` by default, and
round every division down.

**Why.** The brief forbids `f64` in the algorithms. Integers give the same
result on every machine, and rounding down keeps the sum of the shares
within the capacity. The cost: up to one unit per claim is not handed out.
A project that needs finer steps picks a smaller unit.

The wait after a failure is the same case: Doorman multiplies a `float64` by
1.3 (timeutil.go:19-36), and sonnette multiplies an integer by 130 / 100, to
the nanosecond.

## D6. FairShare is max-min fairness (OQ-P3)

**Source.** `FairShare` hands out the leftover in two rounds
(algorithm.go:139-204). With three or more levels of demand the result is
not max-min, and a client can get more than it wants
([algorithms.md](algorithms.md), "Where Doorman's code is not max-min").

**sonnette.** `FairShare` computes max-min fairness exactly.

**Why.** Doorman's comments and documentation describe the iterative
result (algorithm.go:86-94; algorithms.md:59, 69), its two test vectors
agree with max-min (algorithm_test.go:109-153), and the brief asks for
property tests against a reference implementation of max-min fairness,
which Doorman's code would fail.

## D7. A tenant level (OQ-P4)

**Source.** Doorman shares a resource between clients
(algorithm.go:27-40). DynamoDB shares a table's capacity between request
routers (ATC'22 §4.2). Neither shares one capacity between tenants that
each have several clients.

**sonnette.** The algorithm runs between tenants, then between the clients
of each tenant ([algorithms.md](algorithms.md), "Two levels"). With one
tenant it is Doorman.

**Why.** The brief's goal is to split a capacity "between tenants spread
over many machines", with weights per tenant. Without this level a tenant
gets more by using more machines.

## D8. A grant is never negative and never above `wants`

**Source.** `min(x, available)` with no lower bound (algorithm.go:132, 180,
204, 247, 291): when the others hold more than the capacity, the result is
negative. The last branch of `FairShare` can return more than `wants`
(algorithm.go:204).

**sonnette.** The grant is at least zero and, for an algorithm that
respects the capacity, at most `wants`. Learning mode runs no algorithm: its
grant is the `has` of the client, as in the source (algorithm.go:297-302).

**Why.** A negative capacity has no meaning for an unsigned quantity or for
a token bucket (ratelimiter.go:105-106 would read it as "unlimited"). More
than `wants` wastes capacity.

## D9. No resource templates, no globs

**Source.** A resource is matched to a template by name or by glob, with a
`*` template for the rest (design.md:189-200; server.go:616-643).

**sonnette.** Each resource is configured by its identifier. A request for
a resource that is not configured gets no grant for it (design.md:382
describes this case for the client). design.md:200 says the opposite: a request
that matches no template is honored as it is. The Go server cannot meet that
case, because it refuses a configuration without a `*` template
(server.go:430-432). An algorithm is a value that carries its own parameters,
where Doorman has a kind and a list of named parameters (doorman.proto:131-155). There is no description (doorman.proto:188-189).

**Why.** Identifiers are generic types, not strings. A project that wants
templates builds the configuration from them. Named parameters stand for
types that the protocol buffer cannot express. To honor any request for an unknown
resource would leave it without a limit because of a mistake in a name. A program that
wants this configures the resource with `NoAlgorithm`.

## D10. A token bucket that never blocks

**Source.** Doorman's limiter blocks the caller in `Wait` and releases
callers at even steps, with no burst (ratelimiter.go:80-115, 214-228).

**sonnette.** The default `LocalLimiter` is a token bucket that holds one
second of capacity, with `try_acquire` that answers at once and
`next_available` for a caller that wants to wait. `Client` has both, for one
resource and for several.

**Why.** The brief names the token bucket as the default, and DynamoDB's
request routers use one (ATC'22 §4.2). The core cannot block (D1). One
second of burst is design.md:846: the budget of a second is usable at any
time within that second.

## D11. The client finds failures and expiries by itself

**Source.** The Go client learns that a request failed from gRPC, and
checks the expiry of its leases only then (client.go:334-349).

**sonnette.** A request fails when the program says so or when no response
arrives within the request timeout. The client checks the expiry of a lease
on every call that takes the time.

**Why.** Sans-IO: there is no RPC library to report a failure. Checking at
every call is what design.md:393-395 asks for; the Go code is looser than
its design.

## D12. No election and no discovery

**Source.** Servers elect a master; a server that is not the master answers
with the master's address (design.md:293-330, 426-437; server.go:437-482,
741-750).

**sonnette.** None of it. The program decides which allocator is active
and creates a new `Allocator` for each term ([failover.md](failover.md)).

**Why.** Election needs a lock service and a network. The duty that
matters to the core, an empty state at the start of a term, is kept.

## D13. Weights instead of subclients

**Source.** A lease has a number of subclients, and a client with `n`
subclients gets `n` equal shares (algorithm.go:38-39, 112-126, 227-233;
store.go:34-35).

**sonnette.** A claim has a weight. The weight of a tenant comes from the
`Weights` trait. That of a client in its tenant is the number of clients that it
stands for, the `clients` of its request.

**Why.** It is the same arithmetic, for two uses: Doorman's server tree
([tree.md](tree.md)), and tenants that count more than others.

## D14. ProportionalShare tests the overload with the new `wants`

**Source.** `store.SumWants() <= capacity` (algorithm.go:245) reads the
store before it holds the requester's new `wants`. For the same reason, a client that is
new does not count in the excess need of all (`store.Map`, algorithm.go:259-282), and one
that changes its number of subclients counts in the equal share with the old number
(algorithm.go:216-224).

**sonnette.** All three include the requester as it is now.

**Why.** The algorithm is a pure function of the current claims (D1). With
the old value, a client that raises its wants so that the total passes the
capacity gets all the capacity that is free, whatever its share, for one
refresh. The top-up of a new client is too large in the same way: with a capacity of
120, where a wants 130 and has 20, and b wants 10 and has 10, a new c that wants 1000 gets
90 from Doorman's code, and 67 at its next refresh. sonnette gives 67 at once.

## D15. Time is not in whole seconds

**Source.** All times and durations are whole seconds
(doorman.proto:18). Cleaning is done once per second (design.md:513). A
lease length and a refresh interval are at least 1 (server.go:404-410).

**sonnette.** Time is the caller's `Timestamp`, nanoseconds by default.
The store is cleaned at each request. A lease length and a refresh interval
are above zero.

**Why.** Generic time. DynamoDB refreshes every few seconds (ATC'22 §4.2),
and tests and simulations want shorter leases than one second allows.

## D16. Leases are visited in key order

**Source.** The store is a Go map, and `Map` visits it in a random order
(store.go:105-107, 203-207).

**sonnette.** The leases are in a `BTreeMap`, and every visit is in key order.

**Why.** The same inputs must give the same outputs. The position of a claim
breaks ties in the algorithms ([algorithms.md](algorithms.md)), so a random
order would change the grants.

## D17. Learning mode includes its last instant

**Source.** A resource learns while its end time is after now
(resource.go:108), so no longer at the end time itself. A lease is still
valid at its expiry (store.go:174).

**sonnette.** A request at exactly the start plus the learning mode
duration is still learned. The next instant is not.

**Why.** A lease that the old allocator granted just before the restart is
valid up to and including that instant. The algorithm must not hand out its
capacity while it is.

## D18. DRF at two levels (OQ-S31)

**Source.** DRF shares between users, and a user is one participant
 (UCB/EECS-2011-18, §4).

**sonnette.** DRF runs between the tenants, then between the clients of each
 tenant with the tenant's shares as the capacities
 ([dimensions.md](dimensions.md), "The clients of a tenant").

**Why.** The same reason as D7. The cost: between tenants the result has the
 properties of §6.2, but when the clients of one tenant use the resources in
 different mixes, a part of the tenant's shares can stay unused.

## D19. One weight per tenant in DRF

**Source.** A user has a weight for each resource (UCB/EECS-2011-18, §4.3).

**sonnette.** A tenant has one weight, from the `Weights` trait, for every
 resource. This is a special case that §4.3 names.

**Why.** `Weights` has one weight per tenant for a resource alone too (D13),
 and the same tenants are weighted in both cases. Nobody asked for more, and a
 weight per resource can be added in the group algorithm later.

## D20. A node asks per tenant (OQ-P4)

**Source.** A server sends its parent one sum per resource and priority
(server.go:236-256; doorman.proto:73-83).

**sonnette.** One entry per (tenant, resource), as a client. The parent grants per
tenant, and the node splits each grant between its clients ([tree.md](tree.md),
"What a node asks").

**Why.** With one sum the root cannot be fair between tenants, and a tenant on
several leaves gets several shares. The cost is one entry per tenant and leaf at
the parent instead of one per leaf.

## D21. A node without a lease

**Source.** A server without a lease of its own has a capacity of zero, and grants
zero (design.md:530; resource.go:62-70). In learning mode it gives back what its
clients have, before it has a lease itself (design.md:514;
server_state_wrapper.py:130-136). It asks its parent as soon as it is elected
(server.py:91-101).

**sonnette.** Without a lease of its own a node gives no grant, in learning mode
too. After a start it listens for one refresh interval before it asks its parent.
It keeps its identifier when another process takes over
([tree.md](tree.md), "A node without a lease" and "Restarts").

**Why.** A grant of zero is a valid lease and would switch off the fallback of the
client. A lease given in learning mode without one from the parent breaks the
rule that no lease outlives the one above (design.md:622). And a node that asks
before it has heard its children gives their capacity away: up to 122 % of the
capacity was out in a prototype, and never more than 100 % with the listening.

## D22. The algorithm of a node

**Source.** The parent sends the algorithm, its parameters and the safe capacity
with the grant (server.go:285-297, 879-889). design.md:420 has every server load
the global configuration.

**sonnette.** The program configures each node, as design.md says. The safe
capacity comes with the grant, as for any client.

**Why.** An algorithm is a Rust value (D9), so a message cannot carry it.

## D23. Who counts in a node

**Source.** Every client with a lease counts as a subclient of the server
(server.go:250; resource.go:198).

**sonnette.** Only those with `wants` above zero, and at least 1.

**Why.** The parent sees one sum and one number. Ten idle clients would give the
one busy client of a leaf eleven shares. With one flat allocator an idle client
leaves its share to everybody.

## D24. The end of a lease never goes back

**Source.** Nothing. With clocks that agree and a lease of fixed length, a renewal
always ends later.

**sonnette.** A node keeps the later end of its old and its new lease, and an
allocator that renews a lease records the later expiry.

**Why.** In a tree the length of a grant changes at each refresh, and the child
counts it from its request (D3). After a slow answer the new end can be a little
before the old one, and the leases below could then outlive the lease of the node
(T1 in [invariants.md](invariants.md)). Counting a lease longer is always safe.

## D25. The machine's limit follows a usage percentage

**Source.** A DynamoDB node has a token bucket with a rate, checked with the
buckets of the partition (ATC'22 §4.1.1). A percentage of the node's maximum
only triggers a move, not a refusal (§4.3). Dynamo's controller goes from a
measure and a threshold to an amount of work, for background tasks only
(SOSP'07 §6.5).

**sonnette.** The program gives the usage. At a first threshold the machine
signals; at a second one it admits half of what it admitted, and half again at
each report that is still at the threshold, split between tenants with
`FairShare` ([machine-limit.md](machine-limit.md)).

**Why.** Pierre asked for a percentage as the input, because a program knows
how busy its machine is and not how many units per second it can do. Refusing
on that percentage, the halving and the split are additions. They were compared
with refusing everybody and with a proportional controller.

## D30. The tokens of a ring are computed

**Source.** A node of Dynamo picks random positions on the ring, stores them, and
the nodes tell each other by gossip (Dynamo §4.2, §4.8.1).

**sonnette.** Token `i` of an allocator is the hash of its ring key and of `i`
([ring.md](ring.md), "Which allocator owns a resource").

**Why.** The core has no randomness and no messages between allocators. With
computed tokens, two processes with the same list have the same ring.

## D31. One owner, no replicas

**Source.** Dynamo keeps each key on the first `N` nodes that follow it on the
ring (Dynamo §4.3), and hands the data over when a node joins or leaves (§4.9).

**sonnette.** The first allocator only. The new owner of a resource starts empty,
in learning mode.

**Why.** Two allocators that both grant would hand out the capacity twice. And the
state needs no copy: it is computed from the requests of the clients (ATC'22
§4.2; design.md:538).

## D32. A client asks each owner on its own

**Source.** A Doorman client has one server, and sends one request for all its
resources (client.go:319-326). ATC'22 §4.2 does not say how a router asks for
tables that are on different GAC servers.

**sonnette.** One request at a time, one timer and one count of failures for each
allocator that owns something the client uses ([ring.md](ring.md), "The client").
With one allocator it is Doorman's client.

**Why.** One slow or dead allocator must not hold back the resources of the others.

## D33. Leases can be saved

**Source.** The state lives in memory only, and learning mode rebuilds it
(design.md:536-542; ATC'22 §4.2). Doorman's `LeaseStore` (store.go:66-103) is an
interface, "eventually" with other stores (resource.go:138), but it has one, in
memory.

**sonnette.** The default is the same: memory, and learning mode after a restart. A
program can bring a storage ([failover.md](failover.md), "Stored leases"). The core
returns what changes and takes saved leases back. `sonnette` has the asynchronous trait
`LeaseStorage` and an allocator that saves before it answers. There is no trait for the
leases in memory: with the storage outside, a `BTreeMap` is the only plausible one.
A resource can also be taken over by itself, with its own learning mode, where a Doorman
master takes everything.

**Why.** Pierre asked for it on 2026-12-30: learning mode costs one lease length in which
no new client gets anything. A synchronous store does not fit in front of a remote
database, so the dependency is inverted. The terms, the check before each answer and the
outcomes are additions that no paper has. They exist only with a storage.

## D34. A grant is a rate, and an empty bucket asks for nothing

**Source.** GAC gives a router an amount of tokens for the next period. The router asks
for more every few seconds, and also when it has no tokens left, because it used them or
because they expired (ATC'22 §4.2).

**sonnette.** A grant is a rate, as in Doorman (design.md:242-254). The client asks at the
refresh interval, when something is added, and when `wants` changes a lot
([lease-protocol.md](lease-protocol.md), "When the client asks"). A bucket that is empty
does not cause a request.

**Why.** With a rate, the bucket fills up again by itself. That it is empty only says that
the demand is above the rate, and `wants` has told the allocator that already. A client that
is short all the time would ask every 5 s and get the same answer. What does change the
answer is a new `wants`, and that causes an early request. The program has to keep `wants`
true (OQ-S10): if it does not, a client that runs out waits for its refresh, where a router of
GAC would ask at once.

## D35. Capacity that was not used is lost after one second

**Source.** A partition keeps the capacity that it did not use for up to 300 s, and may
spend it if its node has room (ATC'22 §4.1.1, "Bursting").

**sonnette.** The bucket holds one second of the rate (OQ-S8). What does not fit is lost.

**Why.** Doorman's grants are rates that nobody saves. The clients of a resource
are many, so 300 s kept by each of them could come out at the same moment, at many times the
capacity. DynamoDB can allow it because the bucket of the node is behind it. A program that
wants longer bursts gives the client `TokenBucket::with_window`.

## D36. What has no grant yet waits for the refresh interval of the leases held

**Source.** The client asks again after the smallest interval of all its resources. One
without a lease counts as zero, so the wait is the minimum of 5 s (client.go:380-395;
doorman.pb.go:127-132).

**sonnette.** Only the grants and the leases held count. A client that holds one lease and
has no grant for something else waits for the interval of that lease. Without any lease it
waits 5 s, as in Doorman.

**Why.** For a resource that has moved in a ring it is a decision (OQ-S72). For something that never
had a grant, such as a tenant that is new in a leaf of a tree, nobody decided it: the review of the
papers found it ([paper-review.md](paper-review.md)). Issue #128 decides whether it stays.
