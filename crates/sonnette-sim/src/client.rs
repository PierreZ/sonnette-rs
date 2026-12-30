//! A client, in a process of its own.
//!
//! It keeps nothing on a disk: each boot has a new [client](sonnette::Client) with no lease,
//! under the same identifier.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{
    DatagramProvider, DatagramSocket, Process, RandomProvider, SimContext, SimRandomProvider,
    SimulationError, SimulationResult, TimeProvider,
};
use sonnette::{Grant, Limit, Nanos, NanosDuration, Refusal, Request, Response};

use crate::allocator;
use crate::event::{
    AllocatorId, Answer, Claim, ClientId, EARLY, IGNORED, Key, LastWord, Member, Mode, Registry,
    ResourceId, TOGETHER, TenantId, What, nanos,
};
use crate::machine::Server;
use crate::planted::{self, Break};
use crate::quotas::{Quotas, Sent};
use crate::tree::ROOT;
use crate::wire::{LARGEST, Message, PORT};
use crate::workload::Plan;

/// The group of the clients, and the name of each process.
pub const GROUP: &str = "client";

/// The time between two moments at which work arrives, in milliseconds. A
/// change of demand is seen at the next one.
const WORK_EVERY: std::ops::Range<u64> = 50..500;

/// The shortest sleep: a sleep on a clock that runs fast may end a little
/// early.
pub(crate) const SHORTEST: u64 = 1_000;

/// A resource that no client ever uses. Work that needs it is a mistake of the
/// program.
const NEVER_USED: ResourceId = 98;

const SECOND: u128 = 1_000_000_000;

/// The process of one client.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClientProcess;

#[async_trait]
impl Process for ClientProcess {
    fn name(&self) -> &'static str {
        GROUP
    }

    async fn run(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let (registry, plan) = Registry::ready(ctx).await?;
        let at = format!("{}:{PORT}", ctx.my_ip());
        let socket = ctx.network().bind_udp(&at).await?;
        let allocators = addresses_of_allocators(ctx)?;
        let now = || Nanos(nanos(ctx.time().now()));

        let id = ctx.client_id() as ClientId;
        let _last = LastWord(registry.clone(), What::ClientStopped { client: id });
        let booted = now();
        let server = plan
            .machines
            .get(&id)
            .map(|planned| Server::boot(booted, id, *planned, &plan));
        let mut member = Program::boot(booted, id, &plan, server, registry, ctx.random().clone());
        let mut datagram = vec![0; LARGEST];
        loop {
            for (to, message) in member.step(now()) {
                let to = allocators[usize::try_from(to).expect("a few allocators")];
                if socket.send_to(&message.encode(), to).await.is_err()
                    && let Message::Request(request) = message
                {
                    member.client.on_send_failed(now(), request.seq);
                }
            }
            let wait = member.next_step(now()).0.saturating_sub(now().0);
            let wait = Duration::from_nanos(wait.max(SHORTEST));
            let received = moonpool_sim::select! {
                () = ctx.shutdown().cancelled() => return Ok(()),
                received = socket.recv_from(&mut datagram) => received?,
                _ = ctx.time().sleep(wait) => continue,
            };
            if let Some(Message::Response(response)) = Message::decode(&datagram[..received.0]) {
                member.on_response(now(), &response);
            }
        }
    }
}

/// The address of each allocator, by its number.
pub(crate) fn addresses_of_allocators(ctx: &SimContext) -> SimulationResult<Vec<SocketAddr>> {
    let machines = ctx.topology().ips_in_group(allocator::GROUP);
    let addresses = machines.iter().map(|ip| format!("{ip}:{PORT}").parse());
    let addresses: Result<_, _> = addresses.collect();
    addresses.map_err(|_| SimulationError::InvalidState("an allocator has no address".into()))
}

/// A client that does the work that the demand asks for, and writes what it
/// does to the event stream.
struct Program {
    id: ClientId,
    mode: Mode,
    client: Quotas,
    /// The machine that does the work, on some clients.
    server: Option<Server>,
    uses: BTreeMap<Key, Use>,
    /// What the last request to each allocator said that the client holds.
    claimed: BTreeMap<AllocatorId, BTreeMap<Key, Option<u64>>>,
    /// The number of the last request, and when it was sent.
    asked: (u64, Nanos),
    /// A new list that waits, because of [`Break::UsesAListLate`].
    late_list: Option<u64>,
    planted: Option<Break>,
    /// A new demand brought the next request forward.
    is_early: bool,
    /// Some work took several resources at once.
    worked_together: bool,
    /// When work arrives next.
    next_work: Nanos,
    registry: Registry,
    random: SimRandomProvider,
}

/// What the program of a client knows of one key.
struct Use {
    wants: u64,
    /// How many times the client had stopped using the key before.
    departures: u64,
    /// Whether the client had a lease when it last looked, or `None` before
    /// the first look.
    leased: Option<bool>,
    /// The work arrived until then.
    since: Nanos,
    /// The part of a unit that arrived, in units × nanoseconds per second.
    rest: u128,
}

/// The work of one key that arrived since the last time.
struct Arrived {
    key: Key,
    units: u64,
    /// How much of it the client admitted.
    admitted: u64,
}

impl Program {
    fn boot(
        now: Nanos,
        id: ClientId,
        plan: &Plan,
        server: Option<Server>,
        registry: Registry,
        random: SimRandomProvider,
    ) -> Self {
        registry.record(What::ClientBooted { client: id });
        if server.is_some() {
            let now = now.0;
            registry.record(What::Clock { client: id, now });
        }
        let mode = plan.modes[&id];
        let config = planted::client_config(plan.planted, mode, registry.first_seq(id));
        let member = Member::Client(id);
        let asks = plan.tree.as_ref().and_then(|tree| tree.server_of(id));
        let asks = asks.unwrap_or(ROOT);
        let version = registry.list(member, None).filter(|_| asks == ROOT);
        let client = if let Some((ring, version)) = plan.ring.as_ref().zip(version) {
            registry.record(What::ListSeen { member, version });
            Quotas::ring(id, config, Arc::new(ring.clone()), version)
        } else {
            Quotas::one(id, config, asks)
        };
        Self {
            id,
            mode,
            client,
            server,
            uses: BTreeMap::new(),
            claimed: BTreeMap::new(),
            asked: (0, now),
            late_list: None,
            planted: plan.planted,
            is_early: false,
            worked_together: false,
            next_work: now,
            registry,
            random,
        }
    }

    /// Does all that is due, and returns what to send.
    fn step(&mut self, now: Nanos) -> Vec<Sent<Message>> {
        self.record_clock(now);
        self.follow_list(now);
        self.look(now);
        if let Some(server) = &mut self.server {
            server.step(now, &self.registry, &self.random);
        }
        if now >= self.next_work {
            self.work(now);
            let wait = NanosDuration::from_millis(self.random.random_range(WORK_EVERY));
            self.next_work = Nanos(now.0 + wait.0);
        }
        // Before the poll, so that a new demand is in the request.
        let mut messages = self.follow_demand(now);
        while let Some((allocator, mut request)) = self.client.poll(now) {
            if std::mem::take(&mut self.is_early) {
                self.registry.record(What::Count(EARLY));
            }
            self.claim(allocator, &mut request);
            self.asked = (request.seq, now);
            self.registry.record(What::RequestSent {
                client: self.id,
                seq: request.seq,
                allocator,
            });
            messages.push((allocator, Message::Request(request)));
        }
        messages
    }

    /// Takes a new list of allocators, if one has reached the client.
    fn follow_list(&mut self, now: Nanos) {
        let member = Member::Client(self.id);
        let Some(seen) = self.late_list.or(self.client.version()) else {
            return;
        };
        if let Some(version) = self.registry.list(member, Some(seen)) {
            if self.planted == Some(Break::UsesAListLate) {
                self.late_list = Some(version);
            } else {
                self.client.set_list(now, version);
            }
            self.registry.record(What::ListSeen { member, version });
        }
    }

    fn record_clock(&self, now: Nanos) {
        if self.server.is_some() {
            let (client, now) = (self.id, now.0);
            self.registry.record(What::Clock { client, now });
        }
    }

    /// When [`step`](Self::step) has something to do next.
    fn next_step(&self, now: Nanos) -> Nanos {
        let expiries = self.uses.keys().filter_map(|key| {
            let lease = self.client.lease(now, key.tenant, key.resource)?;
            // The lease is still valid at its expiry.
            Some(Nanos(lease.expiry.0.saturating_add(1)))
        });
        let poll = self.client.next_poll(now);
        let server = self.server.as_ref().map(Server::next_step);
        let first = expiries.chain(poll).chain(server).min();
        first.map_or(self.next_work, |first| first.min(self.next_work))
    }

    /// Tells the client what the workload wants now. Returns the releases of
    /// what it wants no more.
    fn follow_demand(&mut self, now: Nanos) -> Vec<Sent<Message>> {
        let demand = self.registry.demand(self.id);
        let mut releases = Vec::new();
        // Also what is wanted again, but was left since the last look.
        let registry = &self.registry;
        let left = self.uses.extract_if(.., |key, used| {
            !demand.contains_key(key) || registry.departure(*key).count != used.departures
        });
        for (key, _) in left {
            let release = self.client.remove(now, key.tenant, key.resource);
            let (owner, release) = release.expect("the client uses the key");
            if registry.departure(key).silently {
                registry.record(What::LeftSilently { key });
            } else {
                registry.record(What::ReleaseSent { key });
                releases.push((owner, Message::Release(release)));
            }
        }
        for (key, wants) in demand {
            if let Some(used) = self.uses.get_mut(&key) {
                if used.wants != wants {
                    used.wants = wants;
                    let before = self.client.next_poll(now);
                    self.client.set_wants(now, key.tenant, key.resource, wants);
                    self.is_early |= self.client.next_poll(now) < before;
                    self.registry.record(What::DemandSeen { key, wants });
                }
                continue;
            }
            self.client.add(now, key.tenant, key.resource, wants);
            self.registry.record(What::DemandSeen { key, wants });
            let used = Use {
                wants,
                departures: self.registry.departure(key).count,
                leased: None,
                since: now,
                rest: 0,
            };
            self.uses.insert(key, used);
        }
        self.look(now);
        releases
    }

    /// Makes the request lie about what the client holds, if the workload asks
    /// for it.
    fn claim(
        &mut self,
        allocator: AllocatorId,
        request: &mut Request<ClientId, TenantId, ResourceId>,
    ) {
        let claim = self.registry.take_claim(self.id);
        let before = self.claimed.remove(&allocator).unwrap_or_default();
        let mut said = BTreeMap::new();
        for entry in &mut request.resources {
            let key = Key {
                client: self.id,
                tenant: entry.tenant,
                resource: entry.resource,
            };
            let has = match claim {
                None => entry.has,
                Some(Claim::False(has)) => Some(has),
                Some(Claim::Stale) => before.get(&key).copied().flatten(),
            };
            if has != entry.has {
                entry.has = has;
                self.registry.record(What::ClaimForged { key, has });
            }
            said.insert(key, has);
        }
        self.claimed.insert(allocator, said);
    }

    /// Records each lease that expired since the last look.
    fn look(&mut self, now: Nanos) {
        for (key, used) in &mut self.uses {
            let lease = self.client.lease(now, key.tenant, key.resource);
            let before = used.leased.replace(lease.is_some());
            if lease.is_some() || before == Some(false) {
                continue;
            }
            if before == Some(true) {
                self.registry.record(What::LeaseDropped { key: *key });
            }
            let limit = self.client.limit(now, key.tenant, key.resource);
            self.registry.record(What::FallbackEntered {
                key: *key,
                mode: self.mode,
                limit: match limit.expect("the client uses the key") {
                    Limit::Rate(rate) => Some(rate),
                    Limit::Unlimited => None,
                },
            });
        }
    }

    /// Asks the client to admit the work that arrived since the last time, in
    /// pieces. Work that is refused does not come back.
    ///
    /// Mostly one piece needs every resource of its tenant, and it gets all of
    /// them or none. The rest of the time each resource has work of its own,
    /// or a resource with no limit left would hide what the others do.
    fn work(&mut self, now: Nanos) {
        let mut tenants: BTreeMap<TenantId, Vec<Arrived>> = BTreeMap::new();
        for (key, used) in &mut self.uses {
            let elapsed = now.0 - used.since.0;
            let arrived = used.rest + u128::from(used.wants) * u128::from(elapsed);
            used.since = now;
            used.rest = arrived % SECOND;
            tenants.entry(key.tenant).or_default().push(Arrived {
                key: *key,
                units: u64::try_from(arrived / SECOND).unwrap_or(u64::MAX),
                admitted: 0,
            });
        }
        for (tenant, mut arrived) in tenants {
            if self.random.random_bool(0.7) {
                self.work_together(now, tenant, &mut arrived);
            } else {
                for one in &mut arrived {
                    self.work_together(now, tenant, std::slice::from_mut(one));
                }
            }
            for one in arrived {
                self.record_work(&one);
            }
        }
    }

    /// Splits what arrived into pieces that need the same part of each
    /// resource.
    fn work_together(&mut self, now: Nanos, tenant: TenantId, arrived: &mut [Arrived]) {
        let pieces: u64 = self.random.random_range(1..12);
        for piece in 0..pieces {
            let mut needs = Vec::new();
            for one in &*arrived {
                let until = |piece: u64| {
                    let units = u128::from(one.units) * u128::from(piece) / u128::from(pieces);
                    u64::try_from(units).expect("a part of the units")
                };
                needs.push((one.key.resource, until(piece + 1) - until(piece)));
            }
            let used = needs.iter().filter(|(_, units)| *units > 0).count();
            if used == 0 {
                continue;
            }
            let is_admitted = match needs[..] {
                _ if self.server.is_some() => self.acquire_on_machine(now, tenant, &needs),
                [(resource, units)] => self
                    .client
                    .try_acquire(now, tenant, resource, units)
                    .is_ok(),
                _ => self.client.try_acquire_all(now, tenant, &needs).is_ok(),
            };
            if !is_admitted {
                continue;
            }
            if used > 1 && !std::mem::replace(&mut self.worked_together, true) {
                self.registry.record(What::Count(TOGETHER));
            }
            for (one, (_, units)) in arrived.iter_mut().zip(needs) {
                one.admitted += units;
            }
        }
    }

    /// Asks the quotas and the machine at once, and records the question and
    /// the answer.
    fn acquire_on_machine(
        &mut self,
        now: Nanos,
        tenant: TenantId,
        needs: &[(ResourceId, u64)],
    ) -> bool {
        let Some(server) = &mut self.server else {
            return false;
        };
        let mut needs = needs.to_vec();
        if self.random.random_bool(0.005) {
            needs.push((NEVER_USED, 1));
        }
        for &(resource, amount) in &needs {
            let client = self.id;
            let key = Key {
                client,
                tenant,
                resource,
            };
            self.registry.record(What::Needed { key, amount });
        }
        let cost = server.cost(needs.iter().map(|(_, units)| *units));
        let result = self
            .client
            .try_acquire_on(now, &mut server.machine, cost, tenant, &needs);
        self.registry.record(What::Answered {
            client: self.id,
            tenant,
            cost,
            answer: Answer::from(result),
        });
        if result.is_ok() {
            server.take(cost);
        } else if result == Err(Refusal::MachineBusy)
            && self.planted == Some(Break::ChargesARefusal)
        {
            let _ = self.client.try_acquire_all(now, tenant, &needs);
        }
        result.is_ok()
    }

    fn record_work(&self, arrived: &Arrived) {
        let key = arrived.key;
        let leased = self.uses[&key].leased == Some(true);
        let (admitted, refused) = (arrived.admitted, arrived.units - arrived.admitted);
        if admitted > 0 {
            let amount = admitted;
            self.registry.record(What::Admitted {
                key,
                amount,
                leased,
            });
        }
        if refused > 0 {
            let amount = refused;
            self.registry.record(What::Refused {
                key,
                amount,
                leased,
            });
        }
    }

    fn on_response(&mut self, now: Nanos, response: &Response<TenantId, ResourceId>) {
        self.record_clock(now);
        self.registry.record(What::ResponseArrived {
            client: self.id,
            seq: response.seq,
        });
        self.look(now);
        let lease = |client: &Quotas, key: &Key| client.lease(now, key.tenant, key.resource);
        let mut before = Vec::new();
        for key in self.uses.keys() {
            let limit = self.client.limit(now, key.tenant, key.resource);
            before.push((lease(&self.client, key), limit));
        }
        let (asked, sent) = self.asked;
        let since = if asked == response.seq {
            now.0 - sent.0
        } else {
            0
        };
        let taken = planted::response(self.planted, response, NanosDuration(since));
        self.client.on_response(now, &taken);
        let mut applied = false;
        for ((key, used), (before, old_limit)) in self.uses.iter_mut().zip(before) {
            // Two requests are never sent at the same instant, so a lease that
            // is the same is the old one.
            let after = lease(&self.client, key).filter(|_| lease(&self.client, key) != before);
            let Some(after) = after else {
                // A node can grant for less time than the answer takes. The rest
                // of such a grant counts: the old lease is gone, and the safe
                // capacity is new.
                let has = |grant: &Grant<_, _>| {
                    (grant.tenant, grant.resource) == (key.tenant, key.resource)
                };
                let is_new = before.is_some() && lease(&self.client, key).is_none()
                    || self.client.limit(now, key.tenant, key.resource) != old_limit;
                if is_new && response.grants.iter().any(has) {
                    applied = true;
                    self.registry.record(What::ResponseExpired {
                        key: *key,
                        seq: response.seq,
                    });
                    // Says so below, also if it had no lease before.
                    used.leased = used.leased.filter(|leased| *leased);
                }
                continue;
            };
            applied = true;
            used.leased = Some(true);
            self.registry.record(What::ResponseApplied {
                key: *key,
                seq: response.seq,
                capacity: after.capacity,
                expires_in: after.expiry.0 - now.0,
            });
        }
        // An allocator that does not own what it is asked for grants nothing.
        if !applied && !response.grants.is_empty() {
            self.registry.record(What::Count(IGNORED));
        }
        self.look(now);
        if let Some(version) = self.late_list.take() {
            self.client.set_list(now, version);
        }
    }
}
