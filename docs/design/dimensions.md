# Several resources per tenant

A tenant often uses several limited things at once: writes per second,
bytes per second, open streams. This file says what v0.1 does about it and
how fairness across resources (DRF) fits later without breaking the API.

## v0.1: independent resources

Each dimension is a **resource** with its own capacity, algorithm and
leases. Doorman already works this way: one request carries a list of
resources (design.md:336; doorman.proto:40-43) and the server decides each
one alone (server.go:794-811).

```text
request of client m1:
  (tenant A, writes/s)  wants 400  has 300
  (tenant A, bytes/s)   wants 8e6  has 8e6
  (tenant B, writes/s)  wants 50   has 50
```

The client admits a piece of work only if every resource it uses says yes.
The program calls `try_acquire` once per resource, or the helper that takes
several at once and takes tokens from all or from none.

### What goes wrong with independent resources

Take tenant A that is limited by bytes and tenant B that is limited by
writes. Each resource is shared fairly on its own, but a tenant can hold a
share of one resource that it cannot use, because it is held back by the
other. That capacity is wasted, and the allocator cannot see it.

A client lowers the damage by itself when its `wants` follows what it
really uses, since the unused part then goes to the others. DRF solves it
properly.

## Later: Dominant Resource Fairness

Source: Ghodsi et al., technical report UCB/EECS-2011-18, §4, §4.2, §4.3.

- The **dominant share** of a tenant is the largest of its shares over all
  resources: its share of writes, its share of bytes, and so on.
- DRF applies max-min fairness to the dominant shares (§4).
- The paper's example: 9 CPUs and 18 GB. User A needs (1 CPU, 4 GB) per
  task, user B (3 CPUs, 1 GB). DRF gives A three tasks and B two. A holds
  2/3 of the memory, B 2/3 of the CPUs (§4.1).
- Weighted DRF divides each share by the weight of the user (§4.3).

For sonnette a "task" is a unit of work and the demand vector of a tenant
is the ratio between its wants on each resource.

## Why the v0.1 API already fits

| DRF needs | v0.1 has |
|---|---|
| The demand of a tenant on every resource, at one moment | A request is a list of (tenant, resource, wants), and the allocator gets the whole list in one call |
| The notion of a user to be fair to | The tenant identifier, and the two-level split of [algorithms.md](algorithms.md) |
| Weights per user | The `Weights` trait |
| A share of a resource as a fraction of its capacity | `Quantity` can compare `a/b` with `c/d` without floating point |
| One capacity per resource | Yes |
| A grant per resource | The response is a list of grants, one per resource |

What DRF adds later, without changing a v0.1 signature:

- A second kind of policy, which sees all resources of a group at once. The
  per-resource `Algorithm` trait stays for the independent case.
- A way to say which resources are decided together (a resource group in
  the configuration). Resources outside a group keep the v0.1 behaviour.
- The store keeps, per tenant, the wants on each resource of the group. It
  already keeps them per resource.

What must not be done in v0.1, so that this stays true:

- No API that takes a single resource per request.
- No `f64` in the algorithms or in the public types.
- No assumption in the client that one (tenant, resource) is granted alone:
  it applies a list of grants.
