# Open questions

Three parts:

1. **Answered by Pierre**: five questions that change what is built. On
   2026-12-30 Pierre approved the recommended answer of each one (option A
   where there are options).
2. **Settled here**: decisions taken while writing the design, where the
   sources are silent or unclear. Each can be reopened.
3. **Where the brief and the sources differ.**

An implementation that meets a new gap adds it to part 2 in its pull
request, with the decision it took.

## 1. Answered by Pierre

### OQ-P1. What does the `sonnette` crate hold?

The brief names three crates and says what two of them are: `sonnette-core`
is the sans-IO core and `sonnette-sim` the simulation. It does not say what
`sonnette`, "the lib", adds to the core.

| Option | Content of `sonnette` |
|---|---|
| **A (chosen)** | A facade, as `paros` is over `paros-consensus`: it re-exports `sonnette-core`, gives type aliases with the default types filled in, passes the features through, and holds the examples and the user documentation. No IO in v0.1 |
| B | A runtime: async drivers that run a `Client` or an `Allocator` on a timer and a transport |
| C | Nothing yet: only `sonnette-core` exists in v0.1 |

Reason for A: the brief says that the core must be glued to moonpool "in
this crate only" (the simulation crate) and that the library has no async
and no network. So v0.1 has nothing to put in a runtime crate. A facade
gives users one stable name to depend on, and a place for B later without
renaming anything.

### OQ-P2. Which crates are published?

The brief says that only one crate is published. crates.io refuses a crate
that depends on an unpublished one, so if `sonnette` depends on
`sonnette-core`, both must be published.

**Chosen:** publish `sonnette-core` and `sonnette`, at one version,
with one tag `v{version}` and one GitHub release on `sonnette`. This is
what Paros does for `paros`, `paros-consensus` and `paros-controller`
(`release-plz.toml`: one `version_group`, tag and release on `paros` only).
`sonnette-sim` has `publish = false` and `release = false`.

The other way to keep one published crate is option C of OQ-P1.

### OQ-P3. FairShare: Doorman's code, or max-min fairness?

Doorman's `FairShare` function is not max-min fairness. It redistributes
the leftover in two rounds only, and its last branch can grant more than a
client wants (algorithm.go:139-204). [algorithms.md](algorithms.md) has an
example where the two differ. The brief asks for both things at once: to
behave as the sources, and to pass property tests against a reference
implementation of max-min fairness.

| Option | `FairShare` is |
|---|---|
| **A (chosen)** | Max-min fairness, exact, with weights. Doorman's two test vectors pass. Recorded as D6 |
| B | A line-by-line port of Doorman's two rounds, and a second algorithm `MaxMin` beside it. The property tests against max-min then apply to `MaxMin` only |

Reason for A: Doorman's own comments and documentation describe the
iterative result; the code is a shortcut. One algorithm is easier to
explain than two that differ in rare cases.

### OQ-P4. Is there a tenant level?

The brief says that the allocator "splits a fixed capacity between tenants
spread over many machines", lists a tenant identifier, and asks for weights
per tenant. No source has tenants: Doorman is fair between clients
(machines), so a tenant on ten machines gets ten shares.

| Option | Fairness is between |
|---|---|
| **A (chosen)** | Tenants first, then the clients of each tenant ([algorithms.md](algorithms.md), "Two levels"). A request entry is (tenant, resource, wants, has). With `()` as the tenant type it is exactly Doorman. Recorded as D7 |
| B | Clients only, as Doorman. "Tenant" is then just a part of the resource identifier: each tenant has its own resource with its own capacity, as each table has in DynamoDB. No capacity moves between tenants |

Reason for A: it is the stated purpose of the library, and B remains
available inside A (use `()` as tenant and one resource per tenant). The
cost is one mechanism that no source describes. It is isolated: one step
in the allocator and one section of the oracle.

### OQ-P5. What bound does the simulation assert on over-commitment?

The brief says that during learning mode and shrink windows the sum of
unexpired leases "stays within a stated bound (Doorman measured a 106 %
worst case)".

What the source says: 106.05 % is the largest value seen in one simulated
run of a three-level server tree with random failures
(design.md:783-799). It is not a bound, it was not measured in production,
and it comes from shortfall between the levels of a tree
(design.md:793; algorithms.md:5), which v0.1 does not have.

In v0.1, what is really out can exceed the capacity only in the windows
that [invariants.md](invariants.md) names (learning mode, a lowered
capacity, a shrink window), and the excess depends on the demand, not on a
fixed ratio.

**Chosen:** the simulation asserts the exact invariants (I1: the
allocator's books; I2: no client uses a lease that the allocator has
freed) and **reports** the largest `held / capacity` of each campaign. It
does not fail a run at 106 %.

Alternative: also fail above a ratio that Pierre picks. Any ratio is a
guess until the first campaigns have run; it can be added then.

A second part of the same question: Doorman frees the capacity of a
lowered grant at once, which is what opens shrink windows. The safe way is
to keep it reserved until the client confirms or the old lease expires.
Doorman rejects that kind of change because it slows convergence
(design.md:801). **Chosen:** as Doorman, in v0.1.

## 2. Settled here

| # | Question | Decision | Reason |
|---|---|---|---|
| OQ-S1 | design.md describes three fallback modes, early refresh and a per-resource 5 s rule; the Go code implements none of them fully ([sources.md](sources.md)). Which one is the specification? | design.md, for the fallback modes and the early refresh. The Go code, for the 5 s rule (OQ-S6) | The brief asks for the three modes and the early refresh by name |
| OQ-S2 | How long is learning mode? The brief says one maximum lease duration | The lease length of the resource by default; configurable; zero turns it off | resource.go:142-166; server.go:172-180 |
| OQ-S3 | The sources say nothing about clocks that drift. What is `max_clock_drift` by default? | 5 % | It is the largest rate error that moonpool's clock model draws (`ClockModel::MAX_RATE_ERROR_PPM`), so the default is safe under the simulator. It shortens a client's lease by about 10 %, which costs little because the refresh interval is much shorter than the lease |
| OQ-S4 | "A client never admits work after its lease expires" against the optimistic and safe modes, which admit work after expiry | The lease is never used after its expiry; what is admitted afterwards comes from the fallback policy (I4) | Both lines of the brief hold when read this way |
| OQ-S5 | "The capacity needed has changed significantly" (design.md:388): how much is that? | `wants` at least doubled or at most halved since the last request, or changed from or to zero. A parameter of the default `RefreshPolicy` | The sources give no number. A factor of two is simple to explain and cannot fire on small noise |
| OQ-S6 | Should the allocator ignore a second request within 5 s (design.md:391, 516-518)? | No. The client keeps a floor of 5 s on its refresh interval, except for a newly added resource | The Go server does not do it; ignoring a request would leave a restarted client without a grant |
| OQ-S7 | When the capacity is lowered, the first client to refresh can drop to zero for one refresh interval ([algorithms.md](algorithms.md)) | Keep Doorman's arithmetic | It is the source's behaviour and it never over-commits. A smoother rule would be an invented mechanism |
| OQ-S8 | How large is the token bucket? DynamoDB does not say | One second of the granted rate; a parameter of the default limiter | design.md:846 |
| OQ-S9 | Gauge resources (a count of work in flight, design.md:73, 849-894) | Not in v0.1. `LocalLimiter` is for rates | The brief asks for a token bucket; a gauge needs a "done" call and its own invariants |
| OQ-S10 | Who computes `wants`? | The program, with `set_wants`. No estimator in v0.1 | Doorman's estimator (adaptive_ratelimiter.go:129-156) divides by a count that looks wrong (line 155) and is not in the brief |
| OQ-S11 | Tree or ring, when one allocator is not enough? | Both, in v0.1 and in the library (Pierre, 2026-12-30). They solve different problems | [hierarchy.md](hierarchy.md), [ring.md](ring.md), [tree.md](tree.md) |
| OQ-S12 | What if the caller passes a time that goes backwards? | The core uses the latest time it has seen | A state machine must not panic on its input. Sources: nothing |
| OQ-S13 | How long does a client wait for a response before it counts a failure? | The request timeout, a parameter; 5 s by default | Sources: nothing (gRPC decides in Doorman). 5 s is the value of Doorman's minimum refresh interval (connection.go:78) |
| OQ-S14 | A request that arrives twice or late at the allocator | Handled as any request. The client ignores the answer by its `seq` | Doorman has no rule. Remembering the last `seq` per client would lock out a client that restarts and counts from zero again |
| OQ-S15 | The dynamic safe capacity divides the capacity by "the number of clients" (resource.go:91-92). With tenants, what is counted? | The clients that the leases in the store of the resource stand for. For a lease of a client, a (tenant, client) pair, this is one | It is `store.Count()`, which adds up the subclients (store.go:92-93) |
| OQ-S16 | The None algorithm | Included | It is in the brief's list of Phase 2 and it is Doorman's answer when an algorithm cannot be built (design.md:629) |
| OQ-S17 | Priorities (design.md:279; doorman.proto:32) | Not ported | No Doorman algorithm reads them (algorithms.md:9, 15). Weights cover the need |
| OQ-S18 | A safe capacity of −1 that turns limits off (configuration.md) | Not ported as a number. A custom `FallbackPolicy` can return `Unlimited` | An unsigned quantity has no −1 |
| OQ-S19 | How do the simulated processes talk? | Datagrams of moonpool's simulated network, one message in each: JSON behind a checksum, so a damaged message is a lost one | Loss, duplication, reordering and delay are then moonpool's own ([simulation.md](simulation.md)). Datagrams fit, so moonpool-rpc with a lossy line, as in Paros's election-sim, is not needed |
| OQ-S20 | Directory layout | `crates/sonnette-core`, `crates/sonnette`, `crates/sonnette-sim` | The brief's layout with the new names. Paros nests one level deeper because it has many crates |
| OQ-S21 | `rust-version` | The pinned toolchain version | The brief says so |
| OQ-S22 | Examples | Each published crate has at least one runnable example | Pierre asked for examples for both `sonnette-core` and `sonnette` (project chat) |
| OQ-S23 | Does a new token bucket start full or empty? | Empty, also after a limit of `Unlimited` | Sources: nothing. A full one would let a client that restarts admit a burst that the allocator never granted |
| OQ-S24 | Does the status of a resource count leases that have expired but are not cleaned yet? | No. `status` skips them and changes nothing | Doorman's `Status` sums the store as it is (resource.go:190-204), up to one cleaning late. The caller gives the time, so the exact answer is available |
| OQ-S25 | Can a large change of demand cut short the wait after a failure? | No. A resource that is added does | design.md:386-389 lets a client ask before the *refresh interval* has expired, and says nothing about the wait after a failure. In the Go client only a new resource cuts that wait (client.go:231-237). A spike of demand must not add load to an allocator that is in trouble |
| OQ-S26 | A client restarts under the same identifier and counts its `seq` from zero again. A late response to its previous life can carry the `seq` that it now waits for. What prevents that? | The program: it gives the first `seq` (`ClientConfig::with_first_seq`), above all those used before, or a new identifier. The default is zero | The client would count an old lease from its new request, which breaks I2. The core has no memory across a restart and no randomness, so only the program can tell the two lives apart. In Doorman each start has a new identifier (client.go:106-115) and gRPC pairs the response with its request |
| OQ-S27 | A release is late, and arrives after the client added the same (tenant, resource) again and got a new lease. The allocator then frees a lease that is in use | As Doorman: a release has no `seq` and frees what is there. The program must not add again while a release can still arrive; to pause, it sets `wants` to zero | server.go:699-705 has the same gap, and design.md:397-412 does not name it. A `seq` in the release would close it, but the allocator would have to keep the last `seq` of each lease |
| OQ-S28 | The client says when work can start (`next_available`). What if the lease ends before that time? | The answer is for the limit in force now, and it does not look past the end of the lease. The documentation says so, and the program calls `try_acquire` again at that time | Sources: nothing. Doorman's `Wait` (ratelimiter.go:214-228) blocks until the limiter lets the caller go, whatever happens to the lease. In most cases a refresh replaces the lease before it ends, so the limit after its end is a guess |
| OQ-S29 | DRF has tasks with one vector of demands (§4.1). What is that vector for a tenant with rates? | Its `wants` on the resources of the group. It gets the same part of each one | A rate is divisible, and §6.1 is about divisible resources. The program must put in one group only resources that the same work uses |
| OQ-S30 | A resource of a group has a capacity of zero. What does a tenant that wants some of it get? | Nothing on the whole group. The others are not affected | The paper has no such case. The resource is full from the start, and §6.1 stops those who use a full resource |
| OQ-S31 | How do the clients of a tenant split its DRF shares? | DRF again, with the tenant's shares as the capacities (D18). The other way gives each client the same part of its wants as the tenant | The paper has no such level. A group of one resource then behaves exactly as FairShare. The cost is capacity that stays unused when the clients of a tenant have different mixes: [dimensions.md](dimensions.md), "The clients of a tenant", has numbers. The other way wastes nothing and is a change in one place, if real workloads show that cost |
| OQ-S32 | Capacity is still held by others on one resource of a group. Is the whole vector lowered to stay in proportion? | No. Each resource is bounded by what is available on it | It is Doorman's rule for each resource (algorithm.go:120), and it converges in the same three rounds. The paper takes nothing back from a running task, so it does not meet the case |
| OQ-S33 | What do the resources of a group have in common? | The group algorithm only. Capacity, lease length, refresh interval, learning mode and safe capacity stay per resource, and the `Algorithm` of a member is not used while it is in the group | Sources: nothing. Every rule about leases (I1 to I6) then holds per resource with no change |
| OQ-S34 | The Go code has no tree of more than two levels, and `TODO`s in the two-level one. What is the specification of the tree? | design.md first, then Doorman's Python simulation, then the Go code | design.md describes the tree as a whole, and `simulation/` runs it with three levels. OQ-S1 is the same choice |
| OQ-S35 | A parent knows the sum and the number of the clients of a node, not who wants what. So the clients of one tenant can get other shares than with one allocator ([tree.md](tree.md)). Send more? | No | It is Doorman's behaviour. The tenants still get exactly their shares, every client at least its equal part, and nothing is left unused. Sending the distribution of the wants would be an invented mechanism |
| OQ-S36 | The lease that a node can give is almost over. When should the child come back? | After half of the lease, if that is sooner than the refresh interval. The floor of the client still applies | algorithm.py:124-129 says one second before the end. sonnette has no whole seconds (D15), and the child counts its lease about 10 % shorter (D3) |
| OQ-S37 | A node in learning mode is lowered by its parent. Does it still give back all that its children claim? | Yes, as Doorman, until learning mode ends | design.md:540. The other way is to stop at its capacity. It ends the shortfall sooner, but the last children to ask would get zero until learning mode ends. A change in one place, if the simulation shows large values |
| OQ-S38 | A machine changes from one leaf to another. Can it bring its lease? | No. It stops using it, and is a new client at the other leaf | Sources: nothing. The second leaf has no capacity for that lease, and in learning mode it would believe the claim |
| OQ-S39 | A group (DRF) has one weight per claim, and a node one number of clients per resource. Which one counts? | The number of clients that want something of any resource of the group, sent in each entry. The parent uses the largest one | Sources: nothing, because Doorman has no groups. It is the number of claims that a flat allocator would have |
| OQ-S40 | design.md:621 allows a parent to give a server more than it asks for, to be ready for new clients | Not done | The grant is never above the wants (D8), and the source gives no rule for how much |
| OQ-S41 | A machine reports that it is full. How much does it admit, and for whom? | Half of what it admitted, and half again while it stays full, split between tenants with FairShare. All of it again once the usage is below the threshold less a margin (D25) | The closest sources give no function: Dynamo §6.5 names a feedback loop, ATC'22 §4.1.2 a proportional controller without its gains. In a model, refusing everybody locks out quiet tenants, and a proportional controller lets a queue of 104 s grow because a usage stops at 100 %: [machine-limit.md](machine-limit.md), "What was measured" |
| OQ-S42 | A machine has several usages, such as CPU and disk | One number. The program gives the highest | Sources: ATC'22 §4.3 looks at throughput and size, and does not say how they combine. The first one that is full is what stops the machine |
| OQ-S43 | The reports of usage stop, or never start | The machine keeps its state: it admits everything, or keeps the last caps. The report gives the age of the usage, and the program decides | Sources: nothing. The quotas still hold, and a lost measure must not become an outage nor lift a limit |
| OQ-S44 | What is a refused caller told? When both the quota and the machine refuse, which one? | One of four reasons, and the quota before the machine | The papers say that a request is rejected and give no reason. The order is that of the checks in ATC'22 §4.1.1. A tenant over its quota must slow down, and another machine would not help it |
| OQ-S50 | ATC'22 §4.2 does not say how a token bucket maps to a server of the GAC ring | Consistent hashing with virtual nodes, and MD5, as Dynamo (SOSP'07) §4.1 and §4.2. The key is the resource | It is the usual meaning of a hash ring, and Dynamo is the paper that describes one. Rendezvous hashing would do the same with no tokens, but no source uses it |
| OQ-S51 | Dynamo §6.2 has three ways to place the virtual nodes. Which one, and how many? | The first one, with 256 tokens per unit of weight | The third one is more even, but it needs the earlier assignment, so the list alone would not give the owner. 256 keeps the largest allocator below 1.3 times the mean in the measurements of [ring.md](ring.md). A program that wants more multiplies all the weights |
| OQ-S52 | What is the key of a DRF group on the ring? | All its resources give the same ring key. The program sees to it | Sources: nothing. A client then finds the owner without knowing the groups, and a group moves as a whole |
| OQ-S53 | What is the version of the list for? | It orders the lists in one process: a version that is not higher is ignored. It goes up by exactly one with each list, so a gap shows that a list was missed (OQ-S71). It is in no message | Sources: nothing. Dynamo §4.8.1 records the time of a membership change. An owner that has an old list cannot find out by itself, with or without a version in the messages that it gets |
| OQ-S54 | An allocator gets a request for a resource that it does not own. Does it say so? | It gives no grant, as for a resource that is not configured, and no reason | The client could not act on a reason: it does not know which of the two has the old list. The program can send versions in its own envelope |
| OQ-S55 | A resource moves. Does the client release its lease at the old owner? | No | The client goes on using the capacity. An old owner that does not know that it is out would give it away at once |
| OQ-S56 | Two processes can have different lists for a while. What does the library do about it? | Learning mode of at least `L` at the new owner, and a stated bound on the time that lists may differ. A longer learning mode is there for those who need it. Nothing else | Sources: nothing. A handover between the two owners would be an invented protocol, and it would not help when they cannot reach each other. Stored leases close the window |
| OQ-S57 | A client has requests out to several allocators. One `seq` for each allocator? | One counter for the client. Each allocator has its own request that waits | A number is then never used twice, also when an allocator leaves the list and comes back. OQ-S26 stays one value for the whole client |
| OQ-S58 | With stored leases, two allocators with different lists can both load a resource. Who wins? | The one with the higher version of the list. The storage refuses a load with a lower one | Sources: nothing. With "the last one wins", they would take it from each other, and the old list could win |
| OQ-S59 | A saved lease has no use for an expiry time after a restart. What is saved? | Its length, and the load counts all of it again. The saved length may be longer than the last grant, never shorter | Sources: nothing. The clocks have different origins (D2). A refresh that changes nothing is then no change. The cost is one more lease length for the capacity of a client that died |
| OQ-S60 | When does a response leave, if leases are saved? | After all the changes behind it are saved. What failed is kept and saved before any later response | Sources: nothing. A saved lease then covers what the client was told |
| OQ-S61 | When can a resource skip learning mode? | After a load of leases that are marked as complete, and the mark is saved only when a learning mode has ended | Sources: nothing. Every other start has leases that nobody knows |
| OQ-S62 | Who owns a resource, when two allocators can load it? | The last one that loaded it, by a term in the storage. An owner checks its terms before every answer, also one that changes nothing | Sources: nothing; it is the lock of Doorman's master election (design.md:426-437) for one resource. Without the check, a renewal can outlive the lease that the new owner counts |
| OQ-S63 | Load all the leases of a resource, or some? | All of them, for a resource or a whole group. Nothing is granted before that | A share needs the wants of all clients, and what is free needs the sum of what they have. Agreed with Pierre |
| OQ-S64 | A save fails. Answer from memory, or not? | The storage decides, at each save. An error means no answer | Decided by Pierre on 2026-12-30: the implementer of the storage decides |
| OQ-S65 | A load fails, or finds nothing. Start without data? | The storage decides. An error means not to start, and a start without data always learns | Decided by Pierre on 2026-12-30: the reply to the load decides |
| OQ-S66 | A resource started without a term, and the storage is back. What is true? | What the storage has, and learning mode once more | Another allocator may have granted, and what this one granted is not in the storage |
| OQ-S67 | What does `Ring` do with a list that names an allocator twice, and how large can a weight be? | The allocator counts once, with its highest weight. A weight is a `u16` above zero | Sources: nothing. The order of the list must not matter, so "the last one wins" is out. The highest weight is also what the tokens of both entries give together. A `u16` keeps the number of a token within its 4 bytes |
| OQ-S68 | A node has a group (DRF), and no lease from its parent yet for one of the resources of a tenant. What do the others get? | That resource does not count for the tenant until the lease is there | Sources: nothing. It is the rule for a resource of a group that is not configured. With a capacity of zero instead, DRF would give nothing of any resource to a client that wants this one, and a tenant that starts to use one more resource would lose the others for a moment |
| OQ-S69 | A node has no lease from its parent, and a client asks for something that the books still have a capacity for. This is so after a load of stored leases, and at the last instant of the lease of the node. What is recorded? | The new wants, with the capacity and the end that the books have | Sources: nothing. The client keeps its lease until then, so its capacity must stay reserved, and not longer: nobody renewed it. In learning mode the claim is recorded for one lease length, because its end is not known |
| OQ-S70 | A node has several resources with different refresh intervals. How long does it listen after a start? | For each resource its own interval. A request then has only the resources that were heard, and the next one is asked for as soon as its time is over | Sources: nothing; the listening itself is D21. With one time for all, the leases of a resource with a short lease could end while the node still listens for another one |
| OQ-S71 | An allocator misses a list, and gets the next one. Did its resources stay with it? | It cannot tell. The version went up by more than one, so `Ring::moves` makes it give up and take over again all that it owns by both lists | Dynamo §4.8.1 keeps the membership changes as a history, because a node can be removed and added back. Found by the simulation: the capacity was out twice. The other way is that the program brings every list to every allocator, in order, but nothing would notice when it does not. The cost is a learning mode at each gap, also when nothing had moved. A client may skip lists, because it keeps its leases anyway |
| OQ-S72 | A client asks a new owner that does not have the list yet, and gets no grant. When does it ask again? | After the refresh interval of the lease that it holds, 5 s at least | As Doorman, whose client keeps the old lease of a resource that an answer leaves out, with its interval (client.go:351-395). Something that has no lease, or whose lease has ended, is asked for again after 5 s ([lease-protocol.md](lease-protocol.md), "When the client asks"). Asking again after 5 s would let the lists travel longer ([ring.md](ring.md), "The safe case"), and cost requests while the lease is still good |
| OQ-S73 | A node sends no release ([tree.md](tree.md), "When a node asks"), and `ProportionalShare` gives a claim its weight also when it wants nothing. So a tenant that left counts at the root for up to one `L`, where one flat allocator would forget it at once. Send a release for this? | No | Nothing is out twice, and the others get the rest one `L` later. Doorman's servers send none either (server.go:228-324), and a late one could free a lease that is in use again (OQ-S27). `FairShare` and `Drf` are not concerned: there a claim that wants nothing changes no share |
| OQ-S74 | With stored leases, can an owner answer without asking the storage each time? | Yes, for a time `V` after a check, zero by default. A new owner then grants nothing for `2V` after its load ([failover.md](failover.md), "A check that is good for a while") | Sources: nothing; it is the idea of a master lease, where the next master waits until the lease of the last one is over. To count the loaded leases for `2V` longer, with no pause, is not safe for a client that goes back to the earlier owner. The cost is the pause at each restart and each move |

### Not confirmed in a source

| Claim | Status |
|---|---|
| Bouncer was published at SIGMOD 2024 | The arXiv text does not name the venue |
| The DRF citations | Section numbers are those of the technical report UCB/EECS-2011-18, not of the NSDI 2011 paper |
| How DynamoDB uses the hash ring of GAC servers | The paper only says that the servers are part of an independent hash ring. sonnette follows Dynamo (OQ-S50) |
| How DynamoDB computes a router's share, how long a token lives, what a router does without GAC | Not in §4.2. sonnette takes these from Doorman |

## 3. Where the brief and the sources differ

| The brief says | The sources say | What was done |
|---|---|---|
| "Doorman measured a 106 % worst case" as a bound for learning mode and shrink windows | A value seen in one simulated run of a three-level tree; shortfall belongs to the tree (design.md:783-799; algorithms.md:5) | OQ-P5 |
| Property tests of the algorithms against a reference implementation of max-min fairness | Doorman's `FairShare` code is not max-min (algorithm.go:139-204) | OQ-P3 |
| `client.go`: refresh timing and the fallback modes | client.go has the refresh timing. The fallback modes are in design.md:283-291 only; the Go client always falls back to zero (client.go:340-347) | OQ-S1 |
| `RefreshPolicy` default: Doorman's refresh interval, plus early renewal when demand changes a lot | Early renewal is allowed by design.md:386-389 and not implemented in client.go:527-537 | OQ-S1, OQ-S5 |
| The local limiter of Doorman, with a token bucket as the default | Doorman's limiter is not a token bucket (ratelimiter.go:80-115). The token bucket is DynamoDB's (ATC'22 §4.2) | D10 |
| Learning mode lasts one maximum lease duration | The default is the lease length; the duration can be configured shorter, longer or zero (doorman.proto:157-165; server.go:172-177) | OQ-S2 |
| GAC servers with in-memory state | The state is ephemeral and computed from client requests (ATC'22 §4.2, by paraphrase) | Same meaning for sonnette |
| A client never admits work after its lease expires | The optimistic and safe modes admit work after expiry (design.md:288-289) | OQ-S4 |
| Tenants | Doorman has clients and resources only | OQ-P4 |
| Only one crate is published | crates.io needs every dependency of a published crate to be published | OQ-P2 |
| `Lease { resource, capacity, expiry, refresh_interval }` in the messages | An expiry time needs synchronized clocks (doorman.proto:20-26) | D2, D3 |
