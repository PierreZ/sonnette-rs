//! The allocator, in a process of its own.
//!
//! It keeps nothing on a disk: each boot has a new [`Allocator`] with no
//! lease, so each boot starts in learning mode.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{
    DatagramProvider, DatagramSocket, Process, SimContext, SimulationResult, TimeProvider,
};
use sonnette::core::Allocator;
use sonnette::{Drf, LeaseChange, Nanos, NanosDuration, Release, Request};

use crate::event::{
    ClientId, Key, LastWord, Registry, ResourceId, Settings, TenantId, What, nanos,
};
use crate::wire::{LARGEST, Message, PORT};
use crate::workload::{Plan, PlannedResource, TenantWeights};

/// The group of the allocator, and the name of its process.
pub const GROUP: &str = "allocator";

/// How often it removes the expired leases of every resource.
const TICK: NanosDuration = NanosDuration::from_secs(1);

/// The process of the allocator.
#[derive(Clone, Copy, Debug, Default)]
pub struct AllocatorProcess;

#[async_trait]
impl Process for AllocatorProcess {
    fn name(&self) -> &'static str {
        GROUP
    }

    async fn run(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let (registry, plan) = Registry::ready(ctx).await?;
        let at = format!("{}:{PORT}", ctx.my_ip());
        let socket = ctx.network().bind_udp(&at).await?;
        let now = || Nanos(nanos(ctx.time().now()));

        let _last = LastWord(registry.clone(), What::AllocatorStopped);
        let mut server = Server::boot(now(), plan, registry);
        let mut tick = now().0 + TICK.0;
        let mut datagram = vec![0; LARGEST];
        loop {
            let wait = Duration::from_nanos(tick.saturating_sub(now().0));
            let received = moonpool_sim::select! {
                () = ctx.shutdown().cancelled() => return Ok(()),
                received = socket.recv_from(&mut datagram) => Some(received?),
                _ = ctx.time().sleep(wait) => None,
            };
            // Before any decision, so that a change counts from its instant.
            server.follow_settings(now());
            if now().0 >= tick {
                server.on_tick(now());
                tick = now().0 + TICK.0;
            }
            let Some((length, from)) = received else {
                continue;
            };
            match Message::decode(&datagram[..length]) {
                Some(Message::Request(request)) => {
                    let response = server.on_request(now(), &request);
                    // The client asks again if this fails.
                    let _ = socket.send_to(&response.encode(), from).await;
                }
                Some(Message::Release(release)) => server.on_release(now(), &release),
                Some(Message::Response(_)) | None => {}
            }
        }
    }
}

/// An allocator that writes what it does to the event stream.
struct Server {
    allocator: Allocator<ClientId, TenantId, ResourceId, u64, Nanos, TenantWeights>,
    /// The leases that the changes tell of: a second copy of the books.
    leases: BTreeMap<Key, u64>,
    registry: Registry,
    plan: Arc<Plan>,
    settings: Settings,
}

impl Server {
    fn boot(now: Nanos, plan: Arc<Plan>, registry: Registry) -> Self {
        registry.record(What::AllocatorBooted);
        let settings = registry.settings(None).expect("the run has started");
        let mut allocator = Allocator::new(now, settings.weights.clone());
        allocator.record_changes();
        let mut server = Self {
            allocator,
            leases: BTreeMap::new(),
            registry,
            plan,
            settings,
        };
        let resources: Vec<_> = server.plan.resources.keys().copied().collect();
        for resource in resources {
            server.configure(now, resource);
        }
        let group = server.plan.group();
        server.allocator.set_group(group, Box::new(Drf));
        server
    }

    /// Takes the new settings, if there are any.
    fn follow_settings(&mut self, now: Nanos) {
        let Some(new) = self.registry.settings(Some(self.settings.version)) else {
            return;
        };
        self.allocator.set_weights(new.weights.clone());
        let old = std::mem::replace(&mut self.settings, new).capacities;
        for (resource, capacity) in self.settings.capacities.clone() {
            if old.get(&resource) != Some(&capacity) {
                self.configure(now, resource);
            }
        }
    }

    /// Configures a resource with its capacity of now.
    fn configure(&mut self, now: Nanos, resource: ResourceId) {
        let planned = PlannedResource {
            capacity: self.settings.capacities[&resource],
            ..self.plan.resources[&resource]
        };
        let config = planned.config();
        self.registry.record(What::ResourceConfigured {
            resource,
            capacity: config.capacity(),
            lease_length: config.lease_length().0,
            refresh_interval: config.refresh_interval().0,
            learning_mode_duration: config.learning_mode_duration().0,
        });
        self.allocator.set_resource(now, resource, config);
        // It frees no lease.
        self.allocator.take_changes();
    }

    fn on_request(
        &mut self,
        now: Nanos,
        request: &Request<ClientId, TenantId, ResourceId>,
    ) -> Message {
        let response = self.allocator.on_request(now, request);
        // The leases that expired come first for each resource, or for all its
        // group, and then its grants, in order. One that repeats the last one is
        // no change.
        let group = self.plan.group();
        let mut changes = self.allocator.take_changes().into_iter().peekable();
        for grant in &response.grants {
            let key = Key {
                client: request.client,
                tenant: grant.tenant,
                resource: grant.resource,
            };
            let is_before = |change: &Change| {
                let both = [change.resource(), &key.resource];
                let is_together = both[0] == both[1] || both.iter().all(|it| group.contains(it));
                is_together && !matches!(change, Change::Set { .. })
            };
            let mut before = Vec::new();
            while let Some(change) = changes.next_if(is_before) {
                before.push(change);
            }
            self.record_freed(before, false);
            let is_this = |change: &Change| {
                matches!(change, Change::Set { resource, lease }
                    if (*resource, lease.tenant) == (key.resource, key.tenant))
            };
            if let Some(Change::Set { lease, .. }) = changes.next_if(is_this) {
                assert_eq!((lease.client, lease.has), (key.client, grant.capacity));
                self.leases.insert(key, lease.has);
            }
            assert_eq!(self.leases.get(&key), Some(&grant.capacity));
            let books = self.books(key.resource);
            let mut entries = request.resources.iter();
            let entry = entries
                .find(|entry| (entry.tenant, entry.resource) == (key.tenant, key.resource))
                .expect("a grant answers an entry of the request");
            let status = self.allocator.status(now, &key.resource);
            self.registry.record(What::Granted {
                key,
                seq: request.seq,
                wants: entry.wants,
                has: entry.has,
                capacity: grant.capacity,
                safe_capacity: grant.safe_capacity,
                learning: status.is_some_and(|status| status.in_learning_mode),
                books,
            });
        }
        assert!(changes.next().is_none(), "a lease comes with a grant");
        for grant in &response.grants {
            let status = self.allocator.status(now, &grant.resource);
            let books = self.books(grant.resource);
            assert_eq!(status.map(|status| status.sum_has), Some(books));
        }
        Message::Response(response)
    }

    fn on_release(&mut self, now: Nanos, release: &Release<ClientId, TenantId, ResourceId>) {
        self.allocator.on_release(now, release);
        let changes = self.allocator.take_changes();
        self.record_freed(changes, true);
    }

    fn on_tick(&mut self, now: Nanos) {
        self.allocator.on_tick(now);
        let changes = self.allocator.take_changes();
        self.record_freed(changes, false);
    }

    /// The sum of the leases of a resource.
    fn books(&self, resource: ResourceId) -> u128 {
        let leases = self
            .leases
            .iter()
            .filter(|(key, _)| key.resource == resource);
        leases.map(|(_, has)| u128::from(*has)).sum()
    }

    /// Records the leases that are gone. The books are those after all of them.
    fn record_freed(&mut self, changes: Vec<Change>, released: bool) {
        let mut freed = Vec::new();
        for change in changes {
            if let Change::Gone {
                resource,
                tenant,
                client,
            } = change
            {
                let key = Key {
                    client,
                    tenant,
                    resource,
                };
                assert!(self.leases.remove(&key).is_some(), "it had this lease");
                freed.push(key);
            }
        }
        for key in freed {
            let books = self.books(key.resource);
            self.registry.record(What::Freed {
                key,
                released,
                books,
            });
        }
    }
}

type Change = LeaseChange<ClientId, TenantId, ResourceId>;
