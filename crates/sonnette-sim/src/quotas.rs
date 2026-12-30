//! The client of `sonnette` that a process runs: that of one allocator, or that
//! of a ring.

use std::sync::Arc;

use sonnette::core::{Client, RingClient};
use sonnette::{Lease, Limit, Machine, Nanos, Refusal, Release, Request, Response, RingKey};

use crate::event::{AllocatorId, ClientId, ResourceId, TenantId};
use crate::planted::{Config, Fallback, Limiter, Refresh};
use crate::ring::RingPlan;
use crate::workload::TenantWeights;

/// A resource with its place on the ring, which is the same for a whole group
/// (`docs/design/open-questions.md`, OQ-S52).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Placed {
    pub(crate) resource: ResourceId,
    pub(crate) key: u64,
}

impl RingKey for Placed {
    fn ring_key(&self) -> impl AsRef<[u8]> {
        self.key.to_be_bytes()
    }
}

/// Every resource with its place, or with one of its own without a ring.
pub(crate) fn placed_in(ring: Option<&RingPlan>, resource: ResourceId) -> Placed {
    let key = resource;
    ring.map_or(Placed { resource, key }, |ring| ring.placed(resource))
}

/// What crosses the network has no place in it.
pub(crate) fn plain_request(
    request: Request<ClientId, TenantId, Placed>,
) -> Request<ClientId, TenantId, ResourceId> {
    let resources = request.resources.into_iter();
    let resources = resources.map(|entry| sonnette::ResourceRequest {
        tenant: entry.tenant,
        resource: entry.resource.resource,
        wants: entry.wants,
        has: entry.has,
        clients: entry.clients,
    });
    Request {
        client: request.client,
        seq: request.seq,
        resources: resources.collect(),
    }
}

pub(crate) fn placed_response(
    ring: Option<&RingPlan>,
    response: &Response<TenantId, ResourceId>,
) -> Response<TenantId, Placed> {
    let grants = response.grants.iter().map(|grant| sonnette::Grant {
        tenant: grant.tenant,
        resource: placed_in(ring, grant.resource),
        capacity: grant.capacity,
        lease_length: grant.lease_length,
        refresh_interval: grant.refresh_interval,
        safe_capacity: grant.safe_capacity,
    });
    Response {
        seq: response.seq,
        grants: grants.collect(),
    }
}

/// What a client sends to whom.
pub(crate) type Sent<M> = (AllocatorId, M);

type OfOne = Client<ClientId, TenantId, ResourceId, u64, Nanos, Fallback, Refresh, Limiter>;
type OfRing =
    RingClient<AllocatorId, ClientId, TenantId, Placed, u64, Nanos, Fallback, Refresh, Limiter>;

pub(crate) enum Quotas {
    /// The client of one allocator, and that one.
    One(AllocatorId, OfOne),
    Ring(Arc<RingPlan>, OfRing),
}

impl Quotas {
    pub(crate) fn one(id: ClientId, config: Config, allocator: AllocatorId) -> Self {
        Self::One(allocator, Client::new(id, config))
    }

    pub(crate) fn ring(id: ClientId, config: Config, plan: Arc<RingPlan>, version: u64) -> Self {
        let client = RingClient::new(id, config, plan.ring(version));
        Self::Ring(plan, client)
    }

    /// The version of its list, if it has one.
    pub(crate) fn version(&self) -> Option<u64> {
        match self {
            Self::One(..) => None,
            Self::Ring(_, client) => Some(client.ring().version()),
        }
    }

    pub(crate) fn set_list(&mut self, now: Nanos, version: u64) {
        if let Self::Ring(plan, client) = self {
            assert!(client.set_ring(now, plan.ring(version)), "a newer list");
        }
    }

    pub(crate) fn add(&mut self, now: Nanos, tenant: TenantId, resource: ResourceId, wants: u64) {
        match self {
            Self::One(_, client) => client.add(now, tenant, resource, wants),
            Self::Ring(plan, client) => client.add(now, tenant, plan.placed(resource), wants),
        };
    }

    pub(crate) fn set_wants(
        &mut self,
        now: Nanos,
        tenant: TenantId,
        resource: ResourceId,
        wants: u64,
    ) {
        match self {
            Self::One(_, client) => client.set_wants(now, &tenant, &resource, wants),
            Self::Ring(plan, client) => {
                client.set_wants(now, &tenant, &plan.placed(resource), wants);
            }
        }
    }

    pub(crate) fn remove(
        &mut self,
        now: Nanos,
        tenant: TenantId,
        resource: ResourceId,
    ) -> Option<Sent<Release<ClientId, TenantId, ResourceId>>> {
        match self {
            Self::One(allocator, client) => {
                Some((*allocator, client.remove(now, &tenant, &resource)?))
            }
            Self::Ring(plan, client) => {
                let (to, release) = client.remove(now, &tenant, &plan.placed(resource))?;
                let resources = release.resources.into_iter();
                let release = Release {
                    client: release.client,
                    resources: resources
                        .map(|(it, placed)| (it, placed.resource))
                        .collect(),
                };
                Some((to, release))
            }
        }
    }

    /// Call it until it returns `None`.
    pub(crate) fn poll(
        &mut self,
        now: Nanos,
    ) -> Option<Sent<Request<ClientId, TenantId, ResourceId>>> {
        match self {
            Self::One(allocator, client) => Some((*allocator, client.poll(now)?)),
            Self::Ring(_, client) => {
                let (to, request) = client.poll(now)?;
                Some((to, plain_request(request)))
            }
        }
    }

    pub(crate) fn next_poll(&self, now: Nanos) -> Option<Nanos> {
        match self {
            Self::One(_, client) => client.next_poll(now),
            Self::Ring(_, client) => client.next_poll(now),
        }
    }

    pub(crate) fn on_response(&mut self, now: Nanos, response: &Response<TenantId, ResourceId>) {
        match self {
            Self::One(_, client) => client.on_response(now, response),
            Self::Ring(plan, client) => {
                client.on_response(now, &placed_response(Some(&**plan), response));
            }
        }
    }

    pub(crate) fn on_send_failed(&mut self, now: Nanos, seq: u64) {
        match self {
            Self::One(_, client) => client.on_send_failed(now, seq),
            Self::Ring(_, client) => client.on_send_failed(now, seq),
        }
    }

    pub(crate) fn lease(
        &self,
        now: Nanos,
        tenant: TenantId,
        resource: ResourceId,
    ) -> Option<Lease> {
        match self {
            Self::One(_, client) => client.lease(now, &tenant, &resource),
            Self::Ring(plan, client) => client.lease(now, &tenant, &plan.placed(resource)),
        }
    }

    pub(crate) fn limit(
        &mut self,
        now: Nanos,
        tenant: TenantId,
        resource: ResourceId,
    ) -> Option<Limit<u64>> {
        match self {
            Self::One(_, client) => client.limit(now, &tenant, &resource),
            Self::Ring(plan, client) => client.limit(now, &tenant, &plan.placed(resource)),
        }
    }

    pub(crate) fn try_acquire(
        &mut self,
        now: Nanos,
        tenant: TenantId,
        resource: ResourceId,
        units: u64,
    ) -> Result<(), Refusal> {
        match self {
            Self::One(_, client) => client.try_acquire(now, &tenant, &resource, units),
            Self::Ring(plan, client) => {
                client.try_acquire(now, &tenant, &plan.placed(resource), units)
            }
        }
    }

    pub(crate) fn try_acquire_all(
        &mut self,
        now: Nanos,
        tenant: TenantId,
        needs: &[(ResourceId, u64)],
    ) -> Result<(), Refusal> {
        match self {
            Self::One(_, client) => client.try_acquire_all(now, &tenant, needs),
            Self::Ring(plan, client) => client.try_acquire_all(now, &tenant, &placed(plan, needs)),
        }
    }

    pub(crate) fn try_acquire_on(
        &mut self,
        now: Nanos,
        machine: &mut Machine<TenantId, TenantWeights>,
        cost: u64,
        tenant: TenantId,
        needs: &[(ResourceId, u64)],
    ) -> Result<(), Refusal> {
        match self {
            Self::One(_, client) => client.try_acquire_on(now, machine, cost, &tenant, needs),
            Self::Ring(plan, client) => {
                client.try_acquire_on(now, machine, cost, &tenant, &placed(plan, needs))
            }
        }
    }
}

fn placed(plan: &RingPlan, needs: &[(ResourceId, u64)]) -> Vec<(Placed, u64)> {
    let needs = needs.iter();
    needs
        .map(|(it, units)| (plan.placed(*it), *units))
        .collect()
}
