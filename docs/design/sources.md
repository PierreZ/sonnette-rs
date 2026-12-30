# Sources

The sources are the specification of sonnette. This file says what each one
contributes and how it is cited in the other design files and in the code.

## How to read a citation

| Form | Meaning |
|---|---|
| `design.md:536-542` | Doorman `doc/design.md`, lines 536 to 542 |
| `algorithm.go:95-206` | Doorman `go/server/doorman/algorithm.go` |
| `client.go`, `server.go`, `store.go`, `resource.go` | Doorman, the files of the table below |
| `ATC'22 §4.2` | the DynamoDB paper, section 4.2 |
| `OQ-P3`, `OQ-S7` | an entry of [open-questions.md](open-questions.md) |
| `D4` | an entry of [deviations.md](deviations.md) |

Every line number of Doorman is a line of commit
`e2b69e17fa85f7ccda14032ebf0daed034e2e7f7` (2016-05-02, the last commit of the
archived repository `github.com/youtube/doorman`).

The papers were read through a tool that answers questions about a page and
paraphrases. Nothing in these files is a quotation of a paper. A claim that
could not be confirmed is marked "not confirmed".

## Doorman (Google / YouTube, Go, Apache-2.0)

Doorman is the main source: sonnette ports its lease protocol, its
algorithms, its lease store and its learning mode.

| File (real path in the repository) | What it contributes |
|---|---|
| `doc/design.md` | The problem (13-18), rate and gauge resources (67-73), the lease (242-254), the client state (256-281), the three fallback modes (283-291), the request and the response (332-391), lease expiry (393-395), release (397-412), the four steps of a request on the server (503-534), learning mode (536-542), the server tree (96-108, 204-220, 548-599), what an algorithm must do (605-623), the algorithms (725-765), convergence and shortfall (767-805), the client API (807-894) |
| `doc/algorithms.md` | The contract of an algorithm (3), shortfall belongs to the tree (5), priorities are not used (7-15), the four algorithms with one worked example each (17-69) |
| `doc/configuration.md` | The parameters of a resource: capacity, safe capacity, lease length, refresh interval, learning mode duration |
| `proto/doorman/doorman.proto` | The messages: `Lease` (22-26), `ResourceRequest` (30-35), `ResourceResponse` (47-51), `ReleaseCapacityRequest` (113-116), `Algorithm` (138-166), `ResourceTemplate` (170-190), the server-to-server messages (73-107) |
| `go/server/doorman/algorithm.go` | `Request` (27-40), the `Algorithm` type (44), `NoAlgorithm` (66-72), `Static` (78-84), `FairShare` (95-206), `ProportionalShare` (213-293), `Learn` (297-302) |
| `go/server/doorman/algorithm_test.go` | Test vectors: `TestStatic` (86), `TestFairShare` (109-130), `TestFairShareLowerExtra` (132-153), `TestProportionalShare` (199) |
| `go/server/doorman/store.go` | The stored `Lease` (20-36), the `LeaseStore` interface (68-103), the in-memory store (105-213): `Assign` (153-167), `Clean` (169-181) |
| `go/server/doorman/resource.go` | `capacity()` (62-70), dynamic safe capacity (81-96), `Decide`: clean, then learn or run the algorithm (100-113), `LoadConfig` (117-125), the end of learning mode (142-166) |
| `go/server/doorman/server.go` | `GetLearningModeEndTime` (174-180), `LoadConfig` (188-219), the upstream loop of an intermediate server (228-324), validation (358-435), a won or lost election resets the state (439-456), `ReleaseCapacity` (663-708), `GetCapacity` (726-811), `GetServerCapacity` (816-895) |
| `go/server/doorman/server_test.go` | `TestLearningMode` (339-383): the server gives back what a client claims, also above the capacity |
| `go/client/doorman/client.go` | The client loop (216-278), one request for all resources (313-326), what happens on a failed request (334-349), applying a response (351-378), the next refresh time (380-395), `Ask` (527-537), release (288-304, 422-442) |
| `go/connection/connection.go` | The minimum refresh interval, 5 s by default (70-78) |
| `go/timeutil/timeutil.go` | The backoff: 1.3 times longer at each retry (19-36) |
| `go/ratelimiter/ratelimiter.go` | The local limiter: a rate spread over sub-intervals, no burst (80-115), negative capacity is unlimited and zero blocks (104-109), `Wait` (214-228) |
| `go/ratelimiter/adaptive_ratelimiter.go` | A limiter that guesses `wants` from the calls to `Wait` over a 10 s window (53-77, 129-156) |
| `simulation/` | The Python simulation that produced the numbers of design.md:767-805, and the only code with a tree of three levels. `algorithm.py`: the refresh interval per level (91-99), a lease that never outlives the server's own (107-133). `server_state_wrapper.py`: the request to the parent (305-334). `scenario_five.py`, `scenario_seven.py`: the tree with 45 clients and its failures |

Paths in the first brief that differ from the real ones: none. The files are
where the brief says.

### What the Go code does not implement

design.md describes more than the Go code does. sonnette follows design.md
for these, and says so at each place (OQ-S1):

| Mechanism | design.md | Go code |
|---|---|---|
| Three fallback modes | 283-291, 393-395 | The client only sets the capacity to zero (client.go:340-347, with a `FIXME` that says it should be the safe capacity). The safe capacity of a response is never read |
| Early refresh when demand changes | 386-389 | `Ask` only stores the new `wants` (client.go:527-537). It goes out with the next refresh |
| At most one request per resource per 5 s, enforced by the server | 391, 516-518 | Not in the server. The client has a 5 s floor on its refresh interval (connection.go:78, client.go:389-393) |
| Priorities | 279, protocol field | No algorithm reads them (algorithms.md:9, 15) |
| A tree of more than two levels, `has` in the request to the parent, a refresh interval per level | 96-108, 552-556, 623 | Not supported (server.go:18-20, 245; resource.go:101-102). `simulation/` has all three |
| `has` checked against the server's record | 520 | `FairShare` logs a difference and uses the server's value (algorithm.go:104-110) |

## DynamoDB (Elhemali et al., USENIX ATC 2022)

`https://www.usenix.org/system/files/atc22-elhemali.pdf`, section 4. Read
by paraphrase; each item was returned by two separate readings.

| Section | What it contributes |
|---|---|
| §4 (introduction) | Why limits enforced per partition failed: capacity was split evenly between partitions, and the load was not even. Hot partitions and throughput dilution after a split throttled tables that were under their provisioned capacity |
| §4.1.1 Bursting | A partition keeps unused capacity for up to 300 s (not used: D35). Two token buckets per partition (allocated, burst) and one per node. Best effort. A request must pass the partition and the node: the model of [machine-limit.md](machine-limit.md) |
| §4.1.2 Adaptive capacity | A controller raises the capacity of throttled partitions. Reactive: it acts after throttling was seen. GAC replaced it |
| §4.2 Global admission control | The model of sonnette's client side. Each request router keeps a **local token bucket** and admits from it. Routers ask the GAC service for tokens at regular intervals of a few seconds, and when they have none left (not used: D34). Tokens are **time-limited**. GAC estimates the global consumption from what clients report and gives each client its share for the next period. The state of a GAC server is ephemeral, computed from client requests, so a server can stop and restart without impact. GAC servers form an independent hash ring. The partition-level buckets stay as a second layer, for defense in depth |
| §4.3 Balancing consumed capacity | A node whose throughput is above a threshold percentage of its maximum sends a list of replicas that could move, chosen by throughput and size. The value of the threshold is not given, and it refuses no request. The model of the signal and the report in [machine-limit.md](machine-limit.md) |

Not in the paper (so sonnette takes these from Doorman): how a share is
computed, the length of a token's life, what a router does when GAC cannot
be reached. How the hash ring is used is not there either: sonnette takes it
from Dynamo (OQ-S50).

The brief says "GAC servers with in-memory state". The paper's word, by
paraphrase, is that the state is ephemeral and computed from client
requests. The meaning for sonnette is the same: nothing is stored durably.

## Dynamo (DeCandia et al., SOSP 2007)

`https://www.cs.princeton.edu/courses/archive/fall15/cos518/papers/dynamo.pdf`.

For the ring ([ring.md](ring.md)):

| Section | What it contributes |
|---|---|
| §4.1 | The key is hashed with MD5 to a number of 128 bits |
| §4.2 | Consistent hashing: a key belongs to the first node after it on the ring, so a node that joins or leaves only affects its neighbours. Virtual nodes: each node has several positions, which spreads its load over all the others when it leaves, and a larger machine gets more |
| §4.3 | Replicas on the next nodes. Not used (D31) |
| §4.8.1 | An administrator adds and removes nodes; a short outage changes nothing in the ring. Nodes draw their tokens at random and spread them by gossip. Not used: D12, D30 |
| §4.9 | Data moves when a node joins or leaves. Not used (D31) |
| §6.2 | Three ways to place the tokens. The first is the one of §4.2; the third, equal parts that are shared out, is the most even and needs coordination (OQ-S51) |

Section 6.5, "Balancing background vs. foreground tasks". Background tasks
(replica synchronization, data handoff) reserve time slices of a shared
resource from an admission controller. A feedback loop watches foreground
work (disk latencies, failed database accesses, queue wait times), compares
a percentile over a trailing window with a threshold (the example is the
99th percentile of read latency over 60 s against 50 ms), and changes the
number of slices that background work gets.

Contribution of §6.5 to sonnette: the idea that a measure and a threshold set how much
work is admitted ([machine-limit.md](machine-limit.md), D25); the function is
not in the paper. It is also the model for a later `LocalLimiter` or capacity
source that follows measured latency ([api.md](api.md), "Later work").

## Bouncer (Xu and Colmenares, LinkedIn, arXiv 2312.15123)

"Admission Control with Response Time Objectives for Low-latency Online
Data Systems". A per-host policy: for each arriving query it estimates the
response time (queue wait plus the processing-time percentile of the query's
type) and rejects the query when an estimate is above the latency objective
of its type. Two strategies stop one type from starving another:
acceptance-allowance and helping-the-underserved.

The brief gives the venue as SIGMOD 2024. The text that was read does not
name the venue: **not confirmed**.

Contribution to sonnette: none to v0.1. A Bouncer-style guard is a
`LocalLimiter` that a project can plug in later.

## Dominant Resource Fairness (Ghodsi et al.)

The file that was read is the technical report UCB/EECS-2011-18
(`https://www2.eecs.berkeley.edu/Pubs/TechRpts/2011/EECS-2011-18.pdf`), not
the NSDI 2011 paper that the brief names. Section numbers below are those
of the technical report and can differ in the NSDI paper.

| Section | What it contributes |
|---|---|
| §4 | The dominant share of a user is its largest share of any resource. DRF applies max-min fairness to dominant shares |
| §4.1 | The example with 9 CPUs and 18 GB: user A (1 CPU, 4 GB per task) gets 3 tasks, user B (3 CPUs, 1 GB per task) gets 2 tasks, both with a dominant share of 2/3 |
| §4.2 | Algorithm 1: give the next task to the user with the lowest dominant share, while it fits |
| §4.1, §4.2 | A user whose demand is met leaves the rest to the others. A user that needs none of a full resource can still grow |
| §4.3 | Weighted DRF: a share is divided by the weight. One weight per user and resource; the same weight on every resource is a special case |
| §5.1, §5.2 | Other policies for several resources: asset fairness, competitive equilibrium from equal incomes |
| §6.1 | Progressive filling, for resources that can be divided in small amounts. Theorem 1: an allocation is DRF when each user has a bottleneck resource |
| §3, §6.2 | The properties: sharing incentive, strategy-proofness, envy-freeness, Pareto efficiency. Theorem 9: no population monotonicity when a demand is zero |
| §6.5 | No policy has sharing incentive, Pareto efficiency and resource monotonicity together |

Contribution to sonnette: [dimensions.md](dimensions.md). It uses §6.1, not
the task scheduler of §4.2.

## Paros and moonpool (how to build and test, not what to build)

| Source | Commit | Use |
|---|---|---|
| `github.com/PierreZ/paros` | `b3d7d742f7c9b103a5ef46787ba1687bbb2a52e1` | The patterns of the repository: `flake.nix`, `clippy.toml`, `rust-toolchain.toml`, `release-plz.toml`, the workflows, and the conventions of a simulation crate (`crates/sim/election-sim`) |
| `github.com/PierreZ/moonpool` | `00d8ccbafcc7f38fc06e9b615907e6502e1ab030` (the commit that Paros pins) | The simulator: `crates/moonpool-sim` |

sonnette-core knows nothing of either. [simulation.md](simulation.md) lists
the moonpool features that the simulation uses, each checked at the pinned
commit.
