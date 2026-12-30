//! A node of a tree, in a process of its own: an allocator whose capacity is a
//! lease from its parent (`docs/design/tree.md`), or right below a ring from the root
//! that owns the resource (`docs/design/ring.md`, "With a tree").
//!
//! It keeps nothing on a disk: each boot has a new [`Node`] with no lease, under
//! the same identifier, which listens before it asks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use moonpool_sim::{DatagramProvider, DatagramSocket, SimContext, SimulationResult, TimeProvider};
use sonnette::core::{Allocator, Node, RingNode};
use sonnette::{
    Drf, Nanos, NanosDuration, NodeConfig, Release, Request, ResourceRequest, Response,
};

use crate::allocator::{End, TICK};
use crate::client::{SHORTEST, addresses_of_allocators};
use crate::event::{
    AllocatorId, ClientId, Key, LastWord, Member, Registry, ResourceId, TenantId, What, nanos,
};
use crate::planted::Break;
use crate::quotas::{Placed, placed_in, placed_response, plain_request};
use crate::ring::RingPlan;
use crate::tree::{ROOT, as_client};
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
    let now = || Nanos(nanos(ctx.time().now()));
    let me = as_client(id);
    let _last = [
        LastWord(registry.clone(), What::AllocatorStopped { allocator: id }),
        LastWord(registry.clone(), What::ClientStopped { client: me }),
    ];
    let mut server = Server::boot(now(), id, plan.clone(), registry.clone());
    let mut tick = now().0 + TICK.0;
    let mut datagram = vec![0; LARGEST];
    loop {
        while let Some((parent, request)) = server.poll(now()) {
            let parent = addresses[usize::try_from(parent).expect("a few allocators")];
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
        server.follow_list(now());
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

/// Below one parent, which has a number, or below the roots of a ring.
enum Tier {
    One(AllocatorId, Node<ClientId, TenantId, Placed, u64, Nanos>),
    Ring(RingNode<AllocatorId, ClientId, TenantId, Placed, u64, Nanos>),
}

/// The same call for both.
macro_rules! both {
    ($tier:expr, $node:ident => $call:expr) => {
        match $tier {
            Tier::One(_, $node) => $call,
            Tier::Ring($node) => $call,
        }
    };
}

impl Tier {
    /// Call it until it returns `None`.
    fn poll(&mut self, now: Nanos) -> Option<(AllocatorId, Request<ClientId, TenantId, Placed>)> {
        match self {
            Self::One(parent, node) => Some((*parent, node.poll(now)?)),
            Self::Ring(node) => node.poll(now),
        }
    }

    fn next_poll(&self, now: Nanos) -> Option<Nanos> {
        both!(self, node => node.next_poll(now))
    }

    fn allocator(&self) -> &Allocator<ClientId, TenantId, Placed, u64, Nanos> {
        both!(self, node => node.allocator())
    }
}

/// A request that waits for its answer.
struct Waiting {
    seq: u64,
    /// It has failed from then on.
    until: u64,
    /// What it asked for, less what moved to another root since then.
    asked: BTreeSet<(TenantId, ResourceId)>,
}

/// A node that writes what it does to the event stream.
struct Server {
    id: AllocatorId,
    node: Tier,
    plan: Arc<Plan>,
    /// The version of its list, if it has one.
    list: Option<u64>,
    /// A new list that waits, because of [`Break::UsesAListLate`].
    late_list: Option<u64>,
    /// What the books have for each child, and the end of it: a second copy.
    leases: BTreeMap<Key, (u64, Nanos)>,
    /// How long a lease lasts, as configured.
    lengths: BTreeMap<ResourceId, NanosDuration>,
    /// The end of each lease from the parent.
    own: BTreeMap<Key, Nanos>,
    /// By the one that was asked.
    waiting: BTreeMap<AllocatorId, Waiting>,
    /// Who gave each lease from a root.
    granted_by: BTreeMap<Key, AllocatorId>,
    registry: Registry,
}

impl Server {
    fn boot(now: Nanos, id: AllocatorId, plan: Arc<Plan>, registry: Registry) -> Self {
        let client = as_client(id);
        registry.record(What::AllocatorBooted { allocator: id });
        registry.record(What::ClientBooted { client });
        let config = NodeConfig::default().with_first_seq(registry.first_seq(client));
        let tree = plan.tree.as_ref().expect("a node is in a tree");
        let parent = tree.parents[&id];
        let ring = plan.ring.as_ref();
        let member = Member::Client(client);
        let list = registry.list(member, None).filter(|_| parent == ROOT);
        let mut node = if let Some((ring, version)) = ring.zip(list) {
            registry.record(What::ListSeen { member, version });
            Tier::Ring(RingNode::new(now, client, config, ring.ring(version)))
        } else {
            Tier::One(parent, Node::new(now, client, config))
        };
        let group = plan.group().into_iter().map(|it| placed_in(ring, it));
        both!(&mut node, node => node.set_group(group, Box::new(Drf)));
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
            let placed = placed_in(ring, resource);
            both!(&mut node, node => node.set_resource(now, placed, config));
        }
        let lengths = plan.resources.iter();
        let lengths = lengths
            .map(|(it, planned)| (*it, planned.lease_length))
            .collect();
        let mut server = Self {
            id,
            node,
            plan,
            list,
            late_list: None,
            leases: BTreeMap::new(),
            own: BTreeMap::new(),
            lengths,
            waiting: BTreeMap::new(),
            granted_by: BTreeMap::new(),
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

    fn ring(&self) -> Option<&RingPlan> {
        self.plan.ring.as_ref()
    }

    fn placed(&self, resource: ResourceId) -> Placed {
        placed_in(self.ring(), resource)
    }

    /// Takes a new list of roots, if one has reached the node.
    fn follow_list(&mut self, now: Nanos) {
        let member = Member::Client(as_client(self.id));
        if self.list.is_none() {
            return;
        }
        let Some(version) = self.registry.list(member, self.list) else {
            return;
        };
        self.list = Some(version);
        if self.plan.planted == Some(Break::UsesAListLate) {
            self.late_list = Some(version);
        } else {
            self.use_list(now, version);
        }
        self.start(now);
        self.registry.record(What::ListSeen { member, version });
    }

    fn use_list(&mut self, now: Nanos, version: u64) {
        let Tier::Ring(node) = &mut self.node else {
            return;
        };
        let plan = self.plan.ring.as_ref().expect("a ring");
        assert!(node.set_ring(now, plan.ring(version)), "a newer list");
        // What moves is new for its new root, and what the old one says does not count.
        for (parent, waiting) in &mut self.waiting {
            let is_owned = |it: ResourceId| node.ring().owner(&plan.placed(it)) == Some(parent);
            waiting.asked.retain(|(_, resource)| is_owned(*resource));
        }
    }

    fn poll(
        &mut self,
        now: Nanos,
    ) -> Option<(AllocatorId, Request<ClientId, TenantId, ResourceId>)> {
        let (parent, request) = self.node.poll(now)?;
        let mut request = plain_request(request);
        self.start(now);
        if self.plan.planted == Some(Break::ForgetsWhatItHolds) {
            for entry in &mut request.resources {
                let key = Key {
                    client: request.client,
                    tenant: entry.tenant,
                    resource: entry.resource,
                };
                // What another root gave.
                if self.granted_by.get(&key) != Some(&parent) {
                    entry.has = None;
                }
            }
        }
        let asked = request.resources.iter();
        let waiting = Waiting {
            seq: request.seq,
            until: now.0 + TIMEOUT,
            asked: asked.map(|it| (it.tenant, it.resource)).collect(),
        };
        self.waiting.insert(parent, waiting);
        self.registry.record(What::RequestSent {
            client: request.client,
            seq: request.seq,
            allocator: parent,
        });
        Some((parent, request))
    }

    fn on_send_failed(&mut self, now: Nanos, seq: u64) {
        both!(&mut self.node, node => node.on_send_failed(now, seq));
        self.waiting.retain(|_, waiting| waiting.seq != seq);
    }

    fn on_tick(&mut self, now: Nanos) {
        self.start(now);
        both!(&mut self.node, node => node.on_tick(now));
    }

    fn on_request(
        &mut self,
        now: Nanos,
        request: &Request<ClientId, TenantId, ResourceId>,
    ) -> Response<TenantId, ResourceId> {
        self.start(now);
        let placed = Request {
            client: request.client,
            seq: request.seq,
            resources: (request.resources.iter())
                .map(|entry| ResourceRequest {
                    tenant: entry.tenant,
                    resource: self.placed(entry.resource),
                    wants: entry.wants,
                    has: entry.has,
                    clients: entry.clients,
                })
                .collect(),
        };
        let response = both!(&mut self.node, node => node.on_request(now, &placed));
        let mut response = plain_response(response);
        if self.plan.planted == Some(Break::OutlivesItsLease) {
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
            let placed = self.placed(key.resource);
            let Some(status) = self.node.allocator().status(now, &placed) else {
                continue;
            };
            let mut booked = None;
            let name = (key.tenant, key.client);
            let books = self.node.allocator();
            books.for_each_lease(now, &placed, |tenant, client, lease| {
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
            assert_eq!(sum, Some(self.books(resource.resource)));
        }
        response
    }

    fn on_release(&mut self, now: Nanos, release: &Release<ClientId, TenantId, ResourceId>) {
        self.start(now);
        let resources = release.resources.iter();
        let placed = Release {
            client: release.client,
            resources: resources
                .map(|(tenant, resource)| (*tenant, self.placed(*resource)))
                .collect(),
        };
        both!(&mut self.node, node => node.on_release(now, &placed));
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
        let keeps = self.plan.planted == Some(Break::KeepsItsCapacity);
        let mut taken = response.clone();
        for grant in taken.grants.iter_mut().filter(|_| keeps) {
            let books = self.node.allocator();
            let placed = self.placed(grant.resource);
            let before = books.parent_lease(now, &grant.tenant, &placed);
            grant.capacity = before.map_or(0, |it| it.capacity).max(grant.capacity);
        }
        // The same rule as in the node: the answer to the last request to this parent, in
        // time, and only for what is still its own.
        let counts = |_: &AllocatorId, it: &mut Waiting| it.seq == seq && now.0 < it.until;
        let waiting = self.waiting.extract_if(.., counts).next();
        let parent = waiting.as_ref().map(|(parent, _)| *parent);
        let asked = waiting.map_or_default(|(_, it)| it.asked);
        let lease = |server: &Self, (tenant, resource): (TenantId, ResourceId)| {
            let placed = server.placed(resource);
            server.node.allocator().parent_lease(now, &tenant, &placed)
        };
        let granted = response.grants.iter().map(|it| (it.tenant, it.resource));
        let ignored: Vec<_> = granted.filter(|it| !asked.contains(it)).collect();
        let before: Vec<_> = ignored.iter().map(|it| lease(self, *it)).collect();
        let placed = placed_response(self.ring(), &taken);
        both!(&mut self.node, node => node.on_response(now, &placed));
        let after: Vec<_> = ignored.iter().map(|it| lease(self, *it)).collect();
        assert_eq!(
            before, after,
            "an answer that does not count changes nothing"
        );
        for grant in &response.grants {
            let (tenant, resource) = (grant.tenant, grant.resource);
            if !asked.contains(&(tenant, resource)) {
                continue;
            }
            let key = Key {
                client,
                tenant,
                resource,
            };
            // One that came too late to be of use is not there.
            let Some(lease) = lease(self, (tenant, resource)) else {
                continue;
            };
            self.own.insert(key, lease.expiry);
            self.granted_by.extend(parent.map(|it| (key, it)));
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
        if let Some(version) = self.late_list.take() {
            self.use_list(now, version);
        }
    }
}

fn plain_response(response: Response<TenantId, Placed>) -> Response<TenantId, ResourceId> {
    let grants = response.grants.into_iter().map(|grant| sonnette::Grant {
        tenant: grant.tenant,
        resource: grant.resource.resource,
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
