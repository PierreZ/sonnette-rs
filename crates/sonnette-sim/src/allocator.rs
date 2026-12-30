//! The allocator, in a process of its own.
//!
//! It keeps nothing on a disk: each boot has a new [`Allocator`] with no
//! lease, so each boot starts in learning mode.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{
    DatagramProvider, DatagramSocket, Process, SimContext, SimulationResult, TimeProvider,
};
use sonnette::core::Allocator;
use sonnette::{Drf, LeaseStore, MemoryStore, Nanos, NanosDuration, Release, Request, StoredLease};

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
    allocator: Allocator<ClientId, TenantId, ResourceId, u64, Nanos, TenantWeights, WatchedStore>,
    changes: Changes,
    registry: Registry,
    plan: Arc<Plan>,
    settings: Settings,
}

impl Server {
    fn boot(now: Nanos, plan: Arc<Plan>, registry: Registry) -> Self {
        registry.record(What::AllocatorBooted);
        let settings = registry.settings(None).expect("the run has started");
        let mut server = Self {
            allocator: Allocator::new(now, settings.weights.clone()),
            changes: Changes::default(),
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
        let changes = &self.changes;
        let store = || WatchedStore {
            leases: MemoryStore::new(),
            resource,
            changes: changes.clone(),
        };
        self.allocator
            .set_resource_with_store(now, resource, config, store);
    }

    fn on_request(
        &mut self,
        now: Nanos,
        request: &Request<ClientId, TenantId, ResourceId>,
    ) -> Message {
        let response = self.allocator.on_request(now, request);
        // One assignment for each grant, in the same order.
        let mut grants = response.grants.iter();
        for change in self.changes.take() {
            let (key, books) = match change {
                Change::Assigned { key, books } => (key, books),
                Change::Freed(freed) => {
                    self.registry.record(freed);
                    continue;
                }
            };
            let grant = grants.next().expect("a lease comes with a grant");
            assert_eq!((grant.tenant, grant.resource), (key.tenant, key.resource));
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
        assert!(grants.next().is_none(), "a grant comes with a lease");
        Message::Response(response)
    }

    fn on_release(&mut self, now: Nanos, release: &Release<ClientId, TenantId, ResourceId>) {
        self.allocator.on_release(now, release);
        self.record_freed();
    }

    fn on_tick(&mut self, now: Nanos) {
        self.allocator.on_tick(now);
        self.record_freed();
    }

    fn record_freed(&self) {
        for change in self.changes.take() {
            if let Change::Freed(freed) = change {
                self.registry.record(freed);
            }
        }
    }
}

/// What happened to one lease in a store.
#[derive(Clone, Copy)]
enum Change {
    /// The lease was made or replaced. `books` is the sum after it.
    Assigned { key: Key, books: u128 },
    /// The lease is gone: a [`What::Freed`].
    Freed(What),
}

/// The changes of every store of an allocator, in order.
#[derive(Clone, Default)]
struct Changes(Arc<Mutex<Vec<Change>>>);

impl Changes {
    fn push(&self, change: Change) {
        let mut changes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        changes.push(change);
    }

    fn take(&self) -> Vec<Change> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The store in memory, which also tells what changes: a response does not say
/// which leases expired, nor the books between two of its grants.
struct WatchedStore {
    leases: MemoryStore<(TenantId, ClientId), u64, Nanos>,
    resource: ResourceId,
    changes: Changes,
}

impl WatchedStore {
    fn key(&self, &(tenant, client): &(TenantId, ClientId)) -> Key {
        Key {
            client,
            tenant,
            resource: self.resource,
        }
    }
}

impl LeaseStore<(TenantId, ClientId), u64, Nanos> for WatchedStore {
    fn get(&self, key: &(TenantId, ClientId)) -> Option<&StoredLease<u64, Nanos>> {
        self.leases.get(key)
    }

    fn assign(&mut self, key: (TenantId, ClientId), lease: StoredLease<u64, Nanos>) {
        self.leases.assign(key, lease);
        self.changes.push(Change::Assigned {
            key: self.key(&key),
            books: self.leases.sum_has(),
        });
    }

    fn release(&mut self, key: &(TenantId, ClientId)) {
        if self.leases.get(key).is_none() {
            return;
        }
        self.leases.release(key);
        self.changes.push(Change::Freed(What::Freed {
            key: self.key(key),
            released: true,
            books: self.leases.sum_has(),
        }));
    }

    fn clean(&mut self, now: Nanos) -> usize {
        let mut before = Vec::new();
        self.leases.for_each(&mut |key, _| before.push(*key));
        let cleaned = self.leases.clean(now);
        if cleaned > 0 {
            before.retain(|key| self.leases.get(key).is_none());
            for key in before {
                self.changes.push(Change::Freed(What::Freed {
                    key: self.key(&key),
                    released: false,
                    books: self.leases.sum_has(),
                }));
            }
        }
        cleaned
    }

    fn sum_has(&self) -> u128 {
        self.leases.sum_has()
    }

    fn sum_wants(&self) -> u128 {
        self.leases.sum_wants()
    }

    fn len(&self) -> usize {
        self.leases.len()
    }

    fn for_each(&self, f: &mut dyn FnMut(&(TenantId, ClientId), &StoredLease<u64, Nanos>)) {
        self.leases.for_each(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watched_store_is_a_lease_store() {
        let new_store = || WatchedStore {
            leases: MemoryStore::new(),
            resource: 0,
            changes: Changes::default(),
        };
        let lease = |has, wants, expiry| StoredLease {
            has,
            wants,
            expiry: Nanos(expiry),
            refresh_interval: NanosDuration(1),
        };
        let leases = [lease(0, 7, 10), lease(5, 5, 20), lease(u64::MAX, 9, 30)];
        sonnette::testing::lease_store(new_store, &[(0, 0), (0, 1), (1, 0)], &leases);
    }
}
