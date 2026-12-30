# The code against the papers

A review of 2026-12-30 (#94), at commit `8077ce0`, by a reader who had written none of the
code. Pierre asked for it: "once everything is done, spawn a reviewer to check the papers against
our implementations". Each source was read first, then the code, and then what the design files say
of both.

It is a record of that day. [deviations.md](deviations.md) and
[open-questions.md](open-questions.md) are what is kept up to date.

## Result

- **No bug in what is granted.** The algorithms, the leases, learning mode, DRF, the tree, the ring and
  the machine limit do what their source says, or what an entry says instead.
- **One finding in the code**: #128. A client that holds a lease waits a full refresh interval for
  something that has no grant yet, where Doorman waits 5 s. **Fixed since**: it waits 5 s too, and
  D36, the entry that this review had for it, is gone.
- **Four departures that no entry had.** They are in deviations.md now: D34 (an empty bucket
  asks for nothing), D35 (no saved capacity), D36 (the finding above), and two more cases in D14.
  D9 now names the line of design.md that says the opposite.
- **Corrections of the text**: "Corrected here", below.

The two additions that Pierre asked about are what the documents say they are. No source refuses work from a
**usage percentage** (D25, OQ-S41 to S44). No source splits a tenant's share **between its machines**
as a second level (D7 and OQ-P4; D18 and OQ-S31 for DRF).

Verdicts: **same**; **recorded**, a departure with an entry; **new entry**, one that had none
before this review; **not used**, a mechanism that sonnette does not have, with the place that says so.

Paths of the code are in `crates/sonnette-core/src/`.

## From the sources to the code

### Doorman (commit `e2b69e1`)

| Mechanism | Source | Code | Verdict |
|---|---|---|---|
| Ask with `wants` and `has`, get a capacity, an end and a refresh interval | design.md:242-254; doorman.proto | `message.rs`: `ResourceRequest`, `Grant` | Recorded: durations in place of dates (D2), `seq` (D4) |
| The client counts the lease | client.go:313-396 | `client/inner.rs`: `on_response` | Recorded: from its request, shortened for drift (D3) |
| Expired leases are removed before a decision | store.go:169-181 | `books.rs`; `Allocator::on_request` | Same |
| Never more than what is free: capacity − granted + what the requester had | algorithm.go:120-126, 238-243 | `Allocator::on_request` | Same |
| None, Static | algorithm.go; algorithms.md:17-41 | `NoAlgorithm`, `Static` | Same |
| ProportionalShare | algorithm.go:212-292 | `ProportionalShare` | Same when settled. Recorded for the first grant (D14, completed here) |
| FairShare | algorithm.go:95-206 | `FairShare` | Recorded: max-min, not two rounds (D6). Never above `wants` (D8) |
| Subclients | algorithm.go:112-126 | `ResourceRequest::clients`, `Claim::weight` | Recorded: weights (D13) |
| Learning mode: give back what is claimed, zero to the others | design.md:536-542; algorithm.go:295-302 | `Allocator::on_request` | Same. The last instant: D17 |
| Its length: one lease by default | resource.go:142-166 | `ResourceConfig::learning_mode_duration` | Same |
| Release | design.md:397-412; server.go:699-705 | `Allocator::on_release`, `Client::remove` | Same, with the same gap (OQ-S27) |
| Safe capacity: configured, or capacity / clients | design.md:289; resource.go:81-96 | `Allocator::on_request`; `Grant::safe_capacity` | Same |
| Three fallback modes | design.md:283-291 | `fallback.rs` | Same. The Go client has none of them (OQ-S1) |
| Ask again after the smallest interval, 5 s at least | client.go:380-395 | `DoormanRefresh`; `client/inner.rs` | **New entry**: not for what has no grant (D36, #128) |
| Ask at once when something is added | client.go:231-237 | `DoormanRefresh` | Same |
| 1 s, then 1.3 times longer, up to 60 s, after failures | client.go:348; timeutil.go:19-36 | `DoormanRefresh` | Same |
| Early refresh when demand changes | design.md:386-389 | `DemandChange` | Same as the design; the Go code does not do it (OQ-S5) |
| One request per 5 s, checked by the server | design.md:391, 516-518 | None | Not used (OQ-S6), nor in the Go server |
| The local limiter: even steps, no burst | ratelimiter.go:80-115 | `TokenBucket` | Recorded (D10, OQ-S8) |
| An estimator of `wants` | adaptive_ratelimiter.go:129-156 | None | Not used (OQ-S10) |
| Templates and globs | design.md:189-200 | None | Not used (D9). For an unknown resource sonnette does the opposite of design.md:200: that was not said |
| Priorities | design.md:279 | None | Not used; no Doorman algorithm reads them |
| Election, discovery | design.md:426-437 | None | Not used (D12) |
| A server asks its parent for the sum of its clients | design.md:552-556; server.go:228-324; server_state_wrapper.py:302-331 | `Node`; `allocator/parent.rs` | Recorded: one sum per tenant (D20), idle clients do not count (D23) |
| No lease outlives the one above | design.md:622; algorithm.py:113-131 | `allocator/parent.rs` | Same |
| The interval halves at each level | algorithm.py:92-101 | `ResourceConfig::at_level` | Same |
| A server without a lease grants zero | design.md:530; server.go:54-64 | `Node`: no grant | Recorded (D21) |
| A shrink window can put more than the capacity out | design.md:785-805 | The same, not hidden | Same (I3, OQ-P5) |

### DynamoDB (ATC'22)

| Mechanism | Source | Code | Verdict |
|---|---|---|---|
| Unused capacity is kept for up to 300 s | §4.1.1 | None | **New entry** (D35) |
| A bucket for the partition and one for the node, both must have room | §4.1.1 | `Client::try_acquire_on` with `Machine` | Same shape. What the machine's limit is: recorded (D25) |
| A burst also asks the nodes of the other replicas | §4.1.1 | None | Not used: no replicas (D31) |
| A controller raises the capacity after throttling | §4.1.2 | None | Not used: GAC replaced it, in the paper too |
| The router admits from a local bucket | §4.2 | `Client::try_acquire`, `TokenBucket` | Same |
| It asks every few seconds | §4.2 | `RefreshPolicy` | Same, with Doorman's timing |
| It asks also when it has no tokens left | §4.2 | None | **New entry** (D34) |
| Tokens are an amount for the next period, and expire | §4.2 | `Grant`: a rate with a length | Same idea, Doorman's form. The rate: **new entry** (D34) |
| GAC estimates the consumption from what routers report | §4.2 | `wants`, given by the program | Recorded: Doorman's `wants` (OQ-S10) |
| The state is ephemeral, computed from requests | §4.2 | `Allocator`, in memory | Same. Storage is an option (D33) |
| GAC servers form an independent hash ring | §4.2 | `Ring`, `RingClient` | Same. How: Dynamo (OQ-S50) |
| The limits of the partitions stay, capped, as a second layer | §4.2 | `Machine` | Same role, another rule (D25) |
| Above a threshold a node reports what could move | §4.3 | `Machine::should_rebalance`, `Machine::report` | Same: a share of the maximum, no value in the paper, nothing is refused by it. The report names tenants, not replicas |

### Dynamo (SOSP'07)

| Mechanism | Source | Code | Verdict |
|---|---|---|---|
| MD5, 128 bits | §4.1 | `ring/md5.rs` | Same |
| A key belongs to the first node after it | §4.2 | `Ring::owner` | Same. A token at the very position of the key counts too; the paper says "larger" |
| Virtual nodes, more for a larger machine | §4.2 | `Ring::new`: 256 tokens per unit of weight | Same. Computed, not drawn (D30) |
| Replicas on the next nodes | §4.3 | None | Not used (D31) |
| An administrator changes the list, gossip carries it | §4.8.1 | `Ring` has a version; the program carries it | Not used (D12); a gap in the versions: OQ-S71 |
| Data moves with its range | §4.9 | `Allocator::take_over`, `give_up`: learning mode | Not used (D31) |
| Equal parts instead of random tokens | §6.2 | None | Not used (OQ-S51) |
| A feedback loop on the latency of users limits background work | §6.5 | `Machine`: a loop on usage limits tenants | Recorded (D25). Only the idea is from there |

### Dominant Resource Fairness (UCB/EECS-2011-18)

| Mechanism | Source | Code | Verdict |
|---|---|---|---|
| The dominant share, raised equally for all | §4.1, §4.2 | `group_algorithm/drf.rs`: `Drf` | Same |
| Who has all it wants stops; who needs a full resource stops; the others go on | §4.2, §6.1 | `Drf` | Same |
| Weights: a vector per user | §4.3 | `GroupClaim::weight`: one number | Recorded (D19). It is the case in which all weights of a user are equal |
| A task starts only if all its resources are there | §4.2 | `Client::try_acquire_all`, for work under the quotas | Same rule, at the client. The shares themselves are divisible, as in §6.1 |
| Asset fairness, CEEI | §5.1, §5.2 | None | Not used. The first breaks the sharing incentive, the second is not strategy-proof |
| Users with an unbounded number of tasks | §6 | `wants` is bounded | Handled as in §4.2: who is satisfied leaves |

The oracle of the simulation (`crates/sonnette-sim/src/oracle/group.rs`) raises one level until each user
is satisfied or stopped, which is the progressive filling of §6.1, in exact fractions. It shares no code
with `Drf`.

### Bouncer (arXiv 2312.15123)

Nothing of it is in the code. What `sources.md` and `api.md` say of it is true. The venue stays
"not confirmed".

## From the code to the sources

What the code does and no source has.

| Mechanism | Code | Entry |
|---|---|---|
| Two levels: tenants, then their clients | `Allocator::on_request` | D7, OQ-P4 |
| The same for DRF | `allocator/group.rs` | D18, OQ-S31 |
| A budget from a usage percentage, halved while the machine is full | `Machine::set_usage` | D25, OQ-S41 to S43 |
| The budget split between tenants | `machine/split.rs` | D25, OQ-S41 |
| Which limit refused | `Refusal` | OQ-S44 |
| Shortening for clock drift; `seq`; the request timeout | `ClientConfig` | D3, D4, D11 |
| Integers, and which claim gets the last unit | `Quantity`, the algorithms | D5, D16 |
| A node listens before it asks | `Node` | D21 |
| The end of a lease never goes back | `allocator/parent.rs` | D24 |
| The versions of the list, and starting again after a gap | `Ring::moves` | OQ-S71 |
| One request for each owner | `RingClient` | D32 |
| A ring of roots with trees below | `RingNode` | hierarchy.md; ring.md, "With a tree" |
| Stored leases, terms, loads | `crates/sonnette/src/stored/`, `saved.rs` | D33, OQ-S58, OQ-S61 to S66 |

## Numbers of the sources, run against the code

**Doorman's own code.** `algorithm.go` and `store.go` ran as they are, with only the protocol buffer types
replaced, on 40,000 random cases: 1 to 8 clients, 1 to 3 subclients each, 8 rounds of requests.

| | Cases | Differ after 8 rounds | Differ after the first round |
|---|---|---|---|
| ProportionalShare | 20,000 | 0 | 0 |
| FairShare | 20,000 | 6,179 | 853 |

In each of the 6,179, the result of Doorman's code is not max-min: that is D6. In 451 cases it gave a
client more than it wants (D8). The clients of these cases all start with nothing, so the case of D14
does not occur in them. It was run apart: 90 with Doorman's code, then 67.4.

The example of [algorithms.md](algorithms.md), "Where Doorman's code is not max-min", gives 21, then
26.33 three times, as written there.

**DRF**, each task as a multiple of a million units:

| Example | Paper | `Drf` |
|---|---|---|
| §4.1: ⟨9, 18⟩, tasks ⟨1, 4⟩ and ⟨3, 1⟩ | 3 and 2 tasks | The same |
| §6.1: ⟨20, 20, 20⟩, tasks ⟨4, 4, 2⟩ and ⟨1, 2, 3⟩ | 3 and 4 tasks | The same, less one unit of 12 million on one resource |
| §6 (Theorem 9): ⟨24, 24⟩, tasks ⟨2, 0⟩, ⟨1, 2⟩, ⟨0, 2⟩ | 9, 6 and 6; without the third, 8 and 8 | The same |
| Ten users, the first needs only resource 1 | All of it, 1/9 for each other | The same |
| The same, and the first claims to need both | 1/10 for each | The same |

## Citations

A script took each of the 305 different citations of a Doorman file with line numbers, in the Markdown, Rust
and HTML files. All name a file that exists, and all but one a range that does: `client.go:128-550`, in a
file of 545 lines (it is in #128). The first and last lines of each range were compared with what is
cited. For the mechanisms of the tables above the whole range was read.

Each section of a paper that the code or the design cites was read, and says what is claimed.

## Corrected here

- `open-questions.md`: OQ-S26 and OQ-S27 were in a table of two columns, so their decision and
  their reason did not show. OQ-S72 said "As Doorman" for more cases than is true.
- `algorithms.md`: a client inside a tenant does not always weigh 1 (D13).
- `lease-protocol.md`: the safe capacity is divided by the number of clients, not of leases (OQ-S15).
- `sources.md`: what of ATC'22 §4.1.1 and §4.2 is not used.
- `tree.md`: when a client without a grant asks again.

## What was not checked

- **The papers were read by paraphrase**, through a tool that answers questions about the PDF. Their words,
  figures and pseudo-code were not seen. Doorman was read in full text.
- **The simulation was read, not judged.** Its oracles were compared with the sources, its judges and
  the numbers of its campaigns were not. No campaign was run for this review.
- **Stored leases** come from no paper. They were compared with their entries only, not proved.
- **Doorman's servers and its Python simulation were not run.** Only its algorithms and its store were.
- `api.md` against the real signatures is for #26.
