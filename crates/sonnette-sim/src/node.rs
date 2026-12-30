//! A node of a tree, in a process of its own: an allocator whose capacity is a
//! lease from its parent (`docs/design/tree.md`).
//!
//! It keeps nothing on a disk: each boot has a new [`Node`] with no lease, under
//! the same identifier, which listens before it asks.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use moonpool_sim::{DatagramProvider, DatagramSocket, SimContext, SimulationResult, TimeProvider};
use sonnette::core::Node;
use sonnette::{Drf, Nanos, NanosDuration, NodeConfig, Release, Request, Response};

use crate::allocator::{End, TICK};
use crate::client::{SHORTEST, addresses_of_allocators};
use crate::event::{
    AllocatorId, ClientId, Key, LastWord, Registry, ResourceId, TenantId, What, nanos,
};
use crate::planted::Break;
use crate::tree::{TreePlan, as_client};
use crate::wire::{LARGEST, Message};
use crate::workload::Plan;

/// How long a node waits for an answer: the default of the library.
const TIMEOUT: u64 = 5_000_000_000;

/// One life of a node. All that it has is gone after it.
pub(crate) async fn serve(
    ctx: &SimContext,
    id: AllocatorId,
    at: &str,
    registry: &Registry,
    plan: &Arc<Plan>,
) -> SimulationResult<End> {
    let socket = ctx.network().bind_udp(at).await?;
    let addresses = addresses_of_allocators(ctx)?;
    let tree = plan.tree.as_ref().expect("a node is in a tree");
    let parent = addresses[usize::try_from(tree.parents[&id]).expect("a few allocators")];
    let now = || Nanos(nanos(ctx.time().now()));
    let me = as_client(id);
    let _last = [
        LastWord(registry.clone(), What::AllocatorStopped { allocator: id }),
        LastWord(registry.clone(), What::ClientStopped { client: me }),
    ];
    let mut server = Server::boot(now(), id, tree, plan, registry.clone());
    let mut tick = now().0 + TICK.0;
    let mut datagram = vec![0; LARGEST];
    loop {
        if let Some(request) = server.poll(now()) {
            let seq = request.seq;
            let message = Message::Request(request).encode();
            if socket.send_to(&message, parent).await.is_err() {
                server.on_send_failed(now(), seq);
            }
        }
        let next = server
            .node
            .next_poll(now())
            .map_or(tick, |at| at.0.min(tick));
        let wait = Duration::from_nanos(next.saturating_sub(now().0).max(SHORTEST));
        let received = moonpool_sim::select! {
            () = ctx.shutdown().cancelled() => return Ok(End::Shutdown),
            received = socket.recv_from(&mut datagram) => Some(received?),
            _ = ctx.time().sleep(wait) => None,
        };
        if registry.is_off(id) {
            return Ok(End::Off);
        }
        if now().0 >= tick {
            server.on_tick(now());
            tick = now().0 + TICK.0;
        }
        let Some((length, from)) = received else {
            continue;
        };
        match Message::decode(&datagram[..length]) {
            Some(Message::Request(request)) => {
                let response = Message::Response(server.on_request(now(), &request));
                // What is below asks again if this fails.
                let _ = socket.send_to(&response.encode(), from).await;
            }
            Some(Message::Release(release)) => server.on_release(now(), &release),
            Some(Message::Response(response)) => server.on_response(now(), &response),
            None => {}
        }
    }
}

/// A node that writes what it does to the event stream.
struct Server {
    id: AllocatorId,
    node: Node<ClientId, TenantId, ResourceId, u64, Nanos>,
    /// What the books have for each child, and the end of it: a second copy.
    leases: BTreeMap<Key, (u64, Nanos)>,
    /// How long a lease lasts, as configured.
    lengths: BTreeMap<ResourceId, NanosDuration>,
    /// The end of each lease from the parent.
    own: BTreeMap<Key, Nanos>,
    /// The request that waits for an answer, and until when.
    waiting: Option<(u64, u64)>,
    parent: AllocatorId,
    planted: Option<Break>,
    registry: Registry,
}

impl Server {
    fn boot(now: Nanos, id: AllocatorId, tree: &TreePlan, plan: &Plan, registry: Registry) -> Self {
        let client = as_client(id);
        registry.record(What::AllocatorBooted { allocator: id });
        registry.record(What::ClientBooted { client });
        let config = NodeConfig::default().with_first_seq(registry.first_seq(client));
        let mut node = Node::new(now, client, config);
        node.set_group(plan.group(), Box::new(Drf));
        for (&resource, planned) in &plan.resources {
            let config = planned.config().at_level(tree.level(id));
            registry.record(What::ResourceConfigured {
                allocator: id,
                resource,
                capacity: 0,
                lease_length: config.lease_length().0,
                refresh_interval: config.refresh_interval().0,
                learning_mode_duration: config.learning_mode_duration().0,
            });
            node.set_resource(now, resource, config);
        }
        let lengths = plan.resources.iter();
        let lengths = lengths.map(|(it, planned)| (*it, planned.lease_length));
        let mut server = Self {
            id,
            node,
            leases: BTreeMap::new(),
            own: BTreeMap::new(),
            lengths: lengths.collect(),
            waiting: None,
            parent: tree.parents[&id],
            planted: plan.planted,
            registry,
        };
        server.start(now);
        server
    }

    /// Before each thing that it does, on both sides: its clock, and the leases
    /// that are over.
    fn start(&mut self, now: Nanos) {
        let client = as_client(self.id);
        self.registry.record(What::Clock { client, now: now.0 });
        let over: Vec<_> = self.leases.extract_if(.., |_, it| it.1 < now).collect();
        for (key, _) in over {
            self.freed(key, false);
        }
        for (key, _) in self.own.extract_if(.., |_, end| *end < now) {
            self.registry.record(What::LeaseDropped { key });
        }
    }

    fn freed(&self, key: Key, released: bool) {
        self.registry.record(What::Freed {
            allocator: self.id,
            key,
            released,
            books: self.books(key.resource),
        });
    }

    fn books(&self, resource: ResourceId) -> u128 {
        let same = self.leases.iter().filter(|(it, _)| it.resource == resource);
        same.map(|(_, (has, _))| u128::from(*has)).sum()
    }

    fn poll(&mut self, now: Nanos) -> Option<Request<ClientId, TenantId, ResourceId>> {
        let request = self.node.poll(now)?;
        self.start(now);
        self.waiting = Some((request.seq, now.0 + TIMEOUT));
        self.registry.record(What::RequestSent {
            client: request.client,
            seq: request.seq,
            allocator: self.parent,
        });
        Some(request)
    }

    fn on_send_failed(&mut self, now: Nanos, seq: u64) {
        self.node.on_send_failed(now, seq);
        self.waiting = None;
    }

    fn on_tick(&mut self, now: Nanos) {
        self.start(now);
        self.node.on_tick(now);
    }

    fn on_request(
        &mut self,
        now: Nanos,
        request: &Request<ClientId, TenantId, ResourceId>,
    ) -> Response<TenantId, ResourceId> {
        self.start(now);
        let mut response = self.node.on_request(now, request);
        if self.planted == Some(Break::OutlivesItsLease) {
            for grant in &mut response.grants {
                grant.lease_length = self.lengths[&grant.resource];
            }
        }
        let allocator = self.id;
        let mut grants = response.grants.iter().peekable();
        for entry in &request.resources {
            let key = Key {
                client: request.client,
                tenant: entry.tenant,
                resource: entry.resource,
            };
            let Some(status) = self.node.allocator().status(now, &key.resource) else {
                continue;
            };
            let mut booked = None;
            let name = (key.tenant, key.client);
            let books = self.node.allocator();
            books.for_each_lease(now, &key.resource, |tenant, client, lease| {
                if (*tenant, *client) == name {
                    booked = Some((lease.has, lease.expiry));
                }
            });
            let booked = booked.expect("what a client asks for is in the books");
            self.leases.insert(key, booked);
            let is_this = |grant: &&sonnette::Grant<TenantId, ResourceId>| {
                (grant.tenant, grant.resource) == (key.tenant, key.resource)
            };
            self.registry.record(match grants.next_if(is_this) {
                Some(grant) => What::Granted {
                    allocator,
                    key,
                    seq: request.seq,
                    wants: entry.wants,
                    has: entry.has,
                    capacity: grant.capacity,
                    lease_length: grant.lease_length.0,
                    refresh_interval: grant.refresh_interval.0,
                    safe_capacity: grant.safe_capacity,
                    learning: status.in_learning_mode,
                    books: self.books(key.resource),
                },
                None => What::Waited {
                    allocator,
                    key,
                    wants: entry.wants,
                    booked: booked.0,
                },
            });
        }
        assert!(grants.next().is_none(), "a grant answers an entry");
        for resource in self.node.allocator().resources() {
            let status = self.node.allocator().status(now, resource);
            let sum = status.map(|status| status.sum_has);
            assert_eq!(sum, Some(self.books(*resource)));
        }
        response
    }

    fn on_release(&mut self, now: Nanos, release: &Release<ClientId, TenantId, ResourceId>) {
        self.start(now);
        self.node.on_release(now, release);
        for &(tenant, resource) in &release.resources {
            let client = release.client;
            let key = Key {
                client,
                tenant,
                resource,
            };
            if self.leases.remove(&key).is_some() {
                self.freed(key, true);
            }
        }
    }

    fn on_response(&mut self, now: Nanos, response: &Response<TenantId, ResourceId>) {
        self.start(now);
        let (client, seq) = (as_client(self.id), response.seq);
        self.registry.record(What::ResponseArrived { client, seq });
        let keeps = self.planted == Some(Break::KeepsItsCapacity);
        let mut taken = response.clone();
        for grant in taken.grants.iter_mut().filter(|_| keeps) {
            let books = self.node.allocator();
            let before = books.parent_lease(now, &grant.tenant, &grant.resource);
            grant.capacity = before.map_or(0, |it| it.capacity).max(grant.capacity);
        }
        self.node.on_response(now, &taken);
        // The same rule as in the node: the answer to the last request, in time.
        let counts = |it: &mut (u64, u64)| it.0 == seq && now.0 < it.1;
        if self.waiting.take_if(counts).is_none() {
            return;
        }
        for grant in &response.grants {
            let (tenant, resource) = (grant.tenant, grant.resource);
            let key = Key {
                client,
                tenant,
                resource,
            };
            // One that came too late to be of use is not there.
            let lease = self.node.allocator().parent_lease(now, &tenant, &resource);
            let Some(lease) = lease else { continue };
            self.own.insert(key, lease.expiry);
            self.registry.record(What::ResponseApplied {
                key,
                seq,
                // What the parent gave, also if the node keeps more.
                capacity: if keeps {
                    grant.capacity
                } else {
                    lease.capacity
                },
                expires_in: lease.expiry.0 - now.0,
            });
        }
    }
}
