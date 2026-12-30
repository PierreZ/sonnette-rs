# The lease protocol

What a client and the allocator say to each other, and when. The types are
in [api.md](api.md). `L` is the lease length of a resource and `R` its
refresh interval.

## Messages

There are three messages. They are plain values: the program that embeds
sonnette carries them.

### Request (client to allocator)

Source: `GetCapacityRequest`, doorman.proto:30-43; design.md:332-359.

| Field | Meaning | Source |
|---|---|---|
| `client` | Who asks. Unique among live clients | design.md:238 |
| `seq` | A number that grows with each request of this client | D4 |
| `resources` | One entry per (tenant, resource) that the client uses. The client always sends all of them | design.md:336; client.go:319-326 |
| entry: `tenant`, `resource` | What the capacity is for | OQ-P4 for `tenant` |
| entry: `wants` | The capacity that the client would like. Zero is allowed | doorman.proto:34; server.go:377 |
| entry: `has` | The capacity of the lease that the client holds now, or nothing if it holds none or if the lease expired | doorman.proto:33; design.md:281, 359 |
| entry: `clients` | How many clients the entry stands for: 1 for a client. It gets the share of that many | doorman.proto:75; D23 |

A node of a tree sends the same request to its parent, with the number of clients
that it speaks for in each entry: [tree.md](tree.md).

With a ring of allocators a client sends one request to each owner, with the
resources of that owner: [ring.md](ring.md).

In Doorman `has` is a whole lease, with its expiry time. The server reads
only its capacity (server.go:766). sonnette sends only the capacity (D2).

### Response (allocator to client)

Source: `GetCapacityResponse`, doorman.proto:47-71.

| Field | Meaning | Source |
|---|---|---|
| `seq` | The `seq` of the request that this answers | D4 |
| `grants` | One grant per entry of the request that names a configured resource. An entry for a resource that the allocator does not know gets no grant | design.md:382; D9 |
| grant: `tenant`, `resource` | As in the request | |
| grant: `capacity` | What the client may use from now on | doorman.proto:25 |
| grant: `lease_length` | How long the grant is valid, as a duration | doorman.proto:23, changed by D2 |
| grant: `refresh_interval` | When the client should ask again | doorman.proto:24 |
| grant: `safe_capacity` | The capacity to use in safe mode | doorman.proto:50 |

### Release (client to allocator)

Source: `ReleaseCapacityRequest`, doorman.proto:113-116; design.md:397-412.

The client and a list of (tenant, resource). The allocator forgets these
leases at once (design.md:544-546; server.go:699-705). There is no answer,
and a lost release is harmless: the lease expires (design.md:412).

## Time

Doorman writes the expiry of a lease as seconds since the epoch
(doorman.proto:20-26) and both sides compare it with their own wall clock.
That needs synchronized clocks. sonnette does not assume them (D2, D3):

- The allocator and each client have their own clock. Two clocks have
  different origins and may run at slightly different speeds. Nobody
  compares two clocks.
- A grant carries durations. Each side turns a duration into a time on its
  own clock.

**Allocator.** When it handles a request at time `p` on its clock, it stores
the expiry `p + L` (store.go:161).

**Client.** It notes the time `s` on its clock when it produced the request.
When the response arrives it sets the expiry to `s + L'`, where

```text
L' = L × (1 − ρ) / (1 + ρ)        rounded down
```

and `ρ` is the configured bound on the rate error of a clock
(`max_clock_drift`, 5 % by default, OQ-S3).

Why this is safe. The request leaves the client before the allocator
handles it. Measured in real time, the client stops using the lease at most
`L' / (1 − ρ)` after the send, and the allocator keeps the lease at least
`L / (1 + ρ)` after it handled the request. With `L'` as above the first
is never later than the second. So **a client never uses a lease that the
allocator already counts as free** ([invariants.md](invariants.md), I2).
The cost is a lease that is about 10 % shorter for the client, which
matters little because `R` is much shorter than `L`.

## What the allocator does with a request

Source: design.md:503-534; resource.go:100-113. For each entry, in the order
of the request:

1. **Clean.** Remove every lease of this resource whose expiry is before
   now (store.go:169-181).
2. **Decide.** In learning mode, the grant is the `has` of the entry, or
   zero if there is none ([failover.md](failover.md)). Otherwise, run the
   algorithm of the resource ([algorithms.md](algorithms.md)).
3. **Record.** Store the grant, the `wants` and the expiry `now + L` for
   this (tenant, client) (store.go:153-167).
4. **Answer.** Add the grant to the response, with `L`, `R` and the safe
   capacity.

The **safe capacity** is the configured one, or, if none is configured, the
capacity of the resource divided by the number of clients that the leases in the
store stand for (design.md:289; resource.go:81-96; OQ-S15).

The allocator does not check `has` against its own record outside learning
mode. Its record wins (algorithm.go:104-110).

Entries are handled one after the other, so the result depends on the order
of arrival. This is Doorman's behaviour: design.md:603 names rounds as an
idea, and the code decides per request (server.go:794-811).

For a resource in a group, step 1 cleans every resource of the group and step 2
runs the algorithm of the group, on the wants of all the entries that the
request has for the same tenant: [dimensions.md](dimensions.md), "In the
allocator".

### Capacity that changes

The program can replace the configuration of a resource at any time
(server.go:188-219). The new capacity applies to the next decision. If the
capacity goes down, the leases that are already out stay valid until each
client refreshes: [invariants.md](invariants.md), "Shrink windows", and the
worked example in [algorithms.md](algorithms.md).

The weights of the tenants can be replaced in the same way
(`Allocator::set_weights`; D13). The capacity does not change, so the books
stay within it, and the shares are the new ones after three rounds of
refreshes.

### Validation

Source: server.go:373-415. `wants` is not negative (the type makes this
true for an unsigned quantity). `L` and `R` are above zero, and `L` is at
least `R`. A configuration that breaks a rule is refused with an error.

## When the client asks

Source: client.go:216-278, 313-396; design.md:384-391. The `RefreshPolicy`
trait decides ([api.md](api.md)); this is the default.

| Event | Next request |
|---|---|
| A (tenant, resource) is added | At once, for all resources (client.go:231-237; design.md:389) |
| A response arrives at time `a` | At `a + max(R_min, floor)`, where `R_min` is the smallest refresh interval of the client's grants and `floor` is the minimum refresh interval, 5 s by default. Something that was asked for and has neither a grant in this response nor a lease counts as an interval of zero, so then it is `a + floor`, whatever else the client holds (client.go:380-395; doorman.pb.go:127-132; connection.go:78) |
| A request fails for the `n`-th time in a row (`n` from 0) | After `min(1 s × 1.3ⁿ, 60 s)` (client.go:348; timeutil.go:19-36) |
| `wants` changed a lot since the last request | At once, but never less than `floor` after the last request, and never before the end of the wait after a failure (design.md:386-391; OQ-S5 for "a lot", OQ-S25) |

A request **fails** when the program reports that it could not be sent, or
when no response with its `seq` arrives before the end of the request timeout
(D11: Doorman learns this from its RPC library). The wait after a timeout
counts from the end of that timeout, whenever the program calls.

The client has at most one request that waits for an answer. It ignores a
response whose `seq` is not the one that it waits for (D4), so also one that
arrives after the request timeout. What is added while a request waits is
asked for as soon as that request is answered or has failed; a grant for it
in the answer to the older request is ignored. A client that uses nothing
sends no request.

So a client that uses a resource which nobody configured asks every `floor` for as long as
it uses it, as in Doorman. In return a tenant that is new below a node is asked for again after 5 s,
and not after the interval of the other leases of its machine
([tree.md](tree.md), "A node without a lease").

Doorman's server is meant to ignore a second request for a resource within
5 s (design.md:391, 516-518), but the Go server does not do it. sonnette
follows the code: the floor is on the client side only (OQ-S6).

## When a lease expires

Source: design.md:281, 283-291, 393-395.

The client looks at the expiry each time it is asked to admit work or to
produce a request. Past the expiry, it drops the lease and the
`FallbackPolicy` gives the limit to use until a new grant arrives. That limit
counts from the expiry, not from the moment when the client looks:

| Mode | Limit after expiry | Meant for | Source |
|---|---|---|---|
| Pessimistic | Zero: admit nothing | Batch work | design.md:287 |
| Optimistic | `wants`: act as if the whole request was granted | Work for users, on a resource that is protected in another way too | design.md:288 |
| Safe capacity | The safe capacity of the last response, or zero if there was none | The default choice | design.md:289-291 |

The Go client only does the first one (client.go:340-347, OQ-S1). It also
looks at the expiry only after a failed request; sonnette looks every time
(D11).

A new client that has no grant yet is in the same state as a client whose
lease expired.

## How the client enforces a grant

Source: ATC'22 §4.2 for the token bucket; design.md:846 for the size of a
burst. The `LocalLimiter` trait ([api.md](api.md)); this is the default.

The capacity of a grant is a rate, in units per second. The client keeps a
token bucket for each (tenant, resource):

- Tokens arrive at the rate of the grant.
- The bucket holds at most one second of tokens (design.md:846: the budget
  of a second does not carry over to the next; OQ-S8).
- `try_acquire(now, n)` takes `n` tokens and answers yes, or takes none and
  answers no. It never waits (D10).
- A new grant changes the rate at once. Tokens above the new size of the
  bucket are dropped; a higher rate adds none.
- A new bucket is empty, and so is one that comes back from a fallback with
  no limit (OQ-S23).

An amount above the size of the bucket is never admitted. Tokens are counted
exactly, so nothing is lost to rounding, but a full bucket loses what
arrives. With a rate of 1 per second the bucket holds a single token, so each
call that comes late loses the time since it filled up. A longer window
avoids that, at the price of a larger burst.

Doorman's own limiter is not a token bucket: it releases callers at even
steps and has no burst (ratelimiter.go:80-115). D10 says why sonnette
follows DynamoDB here.
