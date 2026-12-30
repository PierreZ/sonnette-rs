//! One allocator, some clients and the messages between them, moved by hand.
//!
//! The harness is the program that embeds the core: it owns the clocks, the
//! network and the schedule. It is deterministic, and checks the invariants
//! after each step.

use crate::checks::{Checks, DRIFT, Granted, Key, LEASE, Mode, SECOND};
use sonnette_core::{
    Allocator, Client, ClientConfig, Drf, EqualWeights, FairShare, Limit, Nanos, NanosDuration,
    Release, Request, ResourceConfig, Response,
};
use std::collections::{BTreeMap, BTreeSet};

/// The only resource, unless a test makes a group.
pub const DISK: char = 'd';
/// The longest time between two steps.
const TICK: u64 = SECOND / 10;
/// Longer than three refreshes after the longest wait of a client.
const PATIENCE: u64 = 300 * SECOND;

/// A small generator (`SplitMix64`): the same seed gives the same schedule.
struct Dice(u64);

impl Dice {
    /// A number from 0 to `max`, included.
    fn up_to(&mut self, max: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % (max + 1)
    }

    fn percent(&mut self, chance: u64) -> bool {
        self.up_to(99) < chance
    }
}

/// The clock of one process: `origin + world × rate`.
#[derive(Clone, Copy)]
struct Clock {
    origin: u64,
    /// Parts per million; 1 000 000 is the speed of the world.
    rate: u64,
}

impl Clock {
    fn read(self, world: u64) -> u64 {
        let run = u128::from(world) * u128::from(self.rate) / 1_000_000;
        self.origin + u64::try_from(run).unwrap()
    }

    /// The first world time at which the clock shows `local`.
    fn when(self, local: u64) -> u64 {
        let run = u128::from(local.saturating_sub(self.origin)) * 1_000_000;
        u64::try_from(run.div_ceil(u128::from(self.rate))).unwrap()
    }
}

/// How the network treats a message.
#[derive(Clone, Copy)]
pub struct Weather {
    /// In nanoseconds, from the first to the second one.
    pub delay: (u64, u64),
    /// In percent.
    pub lost: u64,
    pub doubled: u64,
}

impl Weather {
    pub const CALM: Self = Self {
        delay: (SECOND / 50, SECOND / 50),
        lost: 0,
        doubled: 0,
    };
}

#[derive(Clone)]
enum Message {
    Request(Request<u8, char, char, u64>),
    /// With the client that it goes to and the number of the answer.
    Response(u8, u64, Response<char, char, u64, NanosDuration>),
    Release(Release<u8, char, char>),
}

impl Message {
    /// The client that sent it or that it goes to.
    fn client(&self) -> u8 {
        match self {
            Self::Request(request) => request.client,
            Self::Response(client, ..) => *client,
            Self::Release(release) => release.client,
        }
    }
}

struct Server {
    clock: Clock,
    allocator: Allocator<u8, char, char, u64, Nanos>,
}

struct Member {
    clock: Clock,
    client: Client<u8, char, char, u64, Nanos, Mode>,
    /// The tenants and the resources that it uses.
    uses: BTreeSet<(char, char)>,
    /// The `seq` of the last request, and its local time.
    asked: Option<(u64, u64)>,
    /// The `seq` of the last request before the current round.
    before_round: Option<u64>,
    /// Whether a request of the current round was answered.
    refreshed: bool,
}

pub struct World {
    now: u64,
    dice: Dice,
    pub weather: Weather,
    /// The clients that the allocator cannot reach, nor they it.
    cut: BTreeSet<u8>,
    /// By delivery time, then in the order of sending.
    network: BTreeMap<(u64, u64), Message>,
    numbers: u64,
    /// By resource. With more than one, they are decided together.
    capacities: BTreeMap<char, u64>,
    /// Of each resource.
    safe_capacity: Option<u64>,
    server: Option<Server>,
    members: BTreeMap<u8, Member>,
    /// The invariants hold for each resource apart.
    checks: BTreeMap<char, Checks>,
    /// What each client admitted on [`DISK`] since the start.
    pub admitted: BTreeMap<Key, u64>,
    /// The most of [`DISK`] that the clients held together since the script reset it.
    pub peak: u64,
}

impl World {
    /// An allocator that has been alone for so long that the resource is
    /// settled. `rate` is that of its clock, in parts per million.
    pub fn new(seed: u64, capacity: u64, safe_capacity: Option<u64>, rate: u64) -> Self {
        Self::with_group(seed, &[(DISK, capacity)], safe_capacity, rate)
    }

    /// The same with several resources, which are decided together.
    pub fn with_group(
        seed: u64,
        capacities: &[(char, u64)],
        safe_capacity: Option<u64>,
        rate: u64,
    ) -> Self {
        let clock = Clock { origin: 0, rate };
        let mut world = Self {
            now: 0,
            dice: Dice(seed),
            weather: Weather::CALM,
            cut: BTreeSet::new(),
            network: BTreeMap::new(),
            numbers: 0,
            capacities: capacities.iter().copied().collect(),
            safe_capacity,
            server: None,
            members: BTreeMap::new(),
            checks: capacities
                .iter()
                .map(|&(resource, capacity)| (resource, Checks::new(capacity, 0, clock.read(0))))
                .collect(),
            admitted: BTreeMap::new(),
            peak: 0,
        };
        world.start_allocator(rate);
        world.run(4 * LEASE / SECOND);
        world
    }

    /// A new allocator with an empty state and a clock of its own.
    pub fn start_allocator(&mut self, rate: u64) {
        assert!(self.server.is_none(), "one allocator at a time");
        let origin = self.dice.up_to(1_000_000 * SECOND);
        let clock = Clock { origin, rate };
        let local = clock.read(self.now);
        let mut allocator = Allocator::new(Nanos(local), EqualWeights);
        for (&resource, &capacity) in &self.capacities {
            let fair = Box::new(FairShare);
            let refresh = NanosDuration::from_secs(16);
            let mut config =
                ResourceConfig::new(capacity, fair, NanosDuration(LEASE), refresh).unwrap();
            if let Some(safe_capacity) = self.safe_capacity {
                config = config.with_safe_capacity(safe_capacity);
            }
            allocator.set_resource(Nanos(local), resource, config);
        }
        if self.capacities.len() > 1 {
            allocator.set_group(self.capacities.keys().copied(), Box::new(Drf));
        }
        self.server = Some(Server { clock, allocator });
        for checks in self.checks.values_mut() {
            checks.restarted(self.now, local);
        }
    }

    /// The allocator loses everything. What is sent to it is lost.
    pub fn crash_allocator(&mut self) {
        self.server = None;
    }

    /// A client starts, on a clock that is right.
    pub fn join(&mut self, id: u8, mode: Mode, uses: &[(char, u64)]) {
        self.join_with_clock(id, mode, uses, 1_000_000, DRIFT);
    }

    /// `rate` is that of the client's clock, and `drift` what it assumes of
    /// any clock, in parts per million.
    pub fn join_with_clock(
        &mut self,
        id: u8,
        mode: Mode,
        uses: &[(char, u64)],
        rate: u64,
        drift: u64,
    ) {
        let on_disk = |&(tenant, wants)| (tenant, DISK, wants);
        let uses: Vec<_> = uses.iter().map(on_disk).collect();
        self.join_group(id, mode, &uses, rate, drift);
    }

    /// The same, where `uses` has a tenant, a resource and what the client
    /// wants of it.
    pub fn join_group(
        &mut self,
        id: u8,
        mode: Mode,
        uses: &[(char, char, u64)],
        rate: u64,
        drift: u64,
    ) {
        let origin = self.dice.up_to(1_000_000 * SECOND);
        let clock = Clock { origin, rate };
        let local = clock.read(self.now);
        let config = ClientConfig::default()
            .with_fallback(mode)
            .with_max_clock_drift(u32::try_from(drift).unwrap());
        let mut client = Client::new(id, config);
        for &(tenant, resource, wants) in uses {
            assert!(client.add(Nanos(local), tenant, resource, wants));
            self.on(resource)
                .added((id, tenant), local, mode, wants, drift);
        }
        let member = Member {
            clock,
            client,
            uses: uses.iter().map(|&(t, resource, _)| (t, resource)).collect(),
            asked: None,
            before_round: None,
            refreshed: false,
        };
        assert!(self.members.insert(id, member).is_none());
    }

    pub fn set_wants(&mut self, id: u8, tenant: char, wants: u64) {
        self.set_wants_of(id, tenant, DISK, wants);
    }

    pub fn set_wants_of(&mut self, id: u8, tenant: char, resource: char, wants: u64) {
        let member = self.members.get_mut(&id).unwrap();
        let local = member.clock.read(self.now);
        member
            .client
            .set_wants(Nanos(local), &tenant, &resource, wants);
        self.on(resource).wants((id, tenant), local, wants);
    }

    /// The client stops for good and says so.
    pub fn leave(&mut self, id: u8) {
        let mut member = self.forget(id);
        let local = Nanos(member.clock.read(self.now));
        for (tenant, resource) in &member.uses {
            let release = member.client.remove(local, tenant, resource).unwrap();
            self.send(Message::Release(release));
        }
    }

    /// The client stops for good and says nothing.
    pub fn vanish(&mut self, id: u8) {
        self.forget(id);
    }

    fn forget(&mut self, id: u8) -> Member {
        let member = self.members.remove(&id).unwrap();
        for (tenant, resource) in &member.uses {
            self.on(*resource).removed((id, *tenant));
        }
        member
    }

    /// Cuts every client off from the allocator.
    pub fn partition(&mut self) {
        self.cut = self.members.keys().copied().collect();
    }

    pub fn heal(&mut self) {
        self.cut.clear();
    }

    /// What each client holds for each tenant, in order. Everybody must have
    /// a lease.
    pub fn held(&self) -> Vec<u64> {
        self.held_of(DISK)
    }

    pub fn held_of(&self, resource: char) -> Vec<u64> {
        let leases = self.leases(resource);
        let held = leases.into_iter();
        held.map(|(key, lease)| lease.unwrap_or_else(|| panic!("{key:?} has no lease")))
            .collect()
    }

    fn leases(&self, resource: char) -> Vec<(Key, Option<u64>)> {
        let mut leases = Vec::new();
        for (&id, member) in &self.members {
            let local = Nanos(member.clock.read(self.now));
            for (tenant, _) in member.uses.iter().filter(|(_, used)| *used == resource) {
                let lease = member.client.lease(local, tenant, &resource);
                leases.push(((id, *tenant), lease.map(|lease| lease.capacity)));
            }
        }
        leases
    }

    /// The limits of the clients, none of which may have a lease.
    pub fn fallbacks(&mut self) -> Vec<u64> {
        self.fallbacks_of(DISK)
    }

    pub fn fallbacks_of(&mut self, resource: char) -> Vec<u64> {
        let leases = self.leases(resource);
        assert!(leases.iter().all(|(_, lease)| lease.is_none()));
        let mut limits = Vec::new();
        for member in self.members.values_mut() {
            let local = Nanos(member.clock.read(self.now));
            for (tenant, _) in member.uses.iter().filter(|(_, used)| *used == resource) {
                match member.client.limit(local, tenant, &resource) {
                    Some(Limit::Rate(rate)) => limits.push(rate),
                    other => panic!("expected a rate, got {other:?}"),
                }
            }
        }
        limits
    }

    /// What the allocator believes is out.
    pub fn books(&self) -> u128 {
        self.books_of(DISK)
    }

    pub fn books_of(&self, resource: char) -> u128 {
        let server = self.server.as_ref().unwrap();
        let local = Nanos(server.clock.read(self.now));
        server.allocator.status(local, &resource).unwrap().sum_has
    }

    pub fn run(&mut self, seconds: u64) {
        let end = self.now + seconds * SECOND;
        while self.now < end {
            self.step(end);
        }
    }

    /// Runs until every client has refreshed, `count` times one after the
    /// other. Only requests made after the start of a round count for it.
    pub fn rounds(&mut self, count: u32) {
        let end = self.now + PATIENCE;
        for round in 0..count {
            for member in self.members.values_mut() {
                member.before_round = member.asked.map(|(seq, _)| seq);
                member.refreshed = false;
            }
            while !self.members.values().all(|member| member.refreshed) {
                assert!(self.now < end, "round {round} does not end");
                self.step(end);
            }
        }
    }

    fn step(&mut self, end: u64) {
        self.now = self.next_step().clamp(self.now + 1, end);
        self.deliver();
        self.poll();
        self.work();
        self.check();
    }

    /// The time when something is due, or the next tick.
    fn next_step(&self) -> u64 {
        let mut next = self.now + TICK;
        if let Some(((at, _), _)) = self.network.first_key_value() {
            next = next.min(*at);
        }
        for checks in self.checks.values() {
            if let Some(at) = checks.next_bound(self.now) {
                next = next.min(at);
            }
        }
        for member in self.members.values() {
            let local = Nanos(member.clock.read(self.now));
            if let Some(at) = member.client.next_poll(local) {
                next = next.min(member.clock.when(at.0));
            }
        }
        next
    }

    fn send(&mut self, message: Message) {
        if self.dice.percent(self.weather.lost) {
            return;
        }
        if self.dice.percent(self.weather.doubled) {
            self.post(message.clone());
        }
        self.post(message);
    }

    fn post(&mut self, message: Message) {
        let (shortest, longest) = self.weather.delay;
        let at = self.now + shortest + self.dice.up_to(longest - shortest);
        let number = self.number();
        self.network.insert((at, number), message);
    }

    fn on(&mut self, resource: char) -> &mut Checks {
        self.checks.get_mut(&resource).unwrap()
    }

    fn number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    fn deliver(&mut self) {
        while let Some(first) = self.network.first_entry() {
            if first.key().0 > self.now {
                break;
            }
            let message = first.remove();
            // A message that was on its way when the partition began is lost
            // too.
            if self.cut.contains(&message.client()) {
                continue;
            }
            match message {
                Message::Request(request) => self.on_request(&request),
                Message::Response(id, answer, response) => self.on_response(id, answer, &response),
                Message::Release(release) => self.on_release(&release),
            }
        }
    }

    fn on_request(&mut self, request: &Request<u8, char, char, u64>) {
        let answer = self.number();
        let Some(server) = &mut self.server else {
            return;
        };
        let local = server.clock.read(self.now);
        let response = server.allocator.on_request(Nanos(local), request);
        assert_eq!(response.grants.len(), request.resources.len());
        for (entry, grant) in request.resources.iter().zip(&response.grants) {
            let key = (request.client, grant.tenant);
            let granted = Granted {
                capacity: grant.capacity,
                safe_capacity: grant.safe_capacity,
                at: self.now,
            };
            self.on(grant.resource)
                .granted(answer, key, local, entry.has, granted);
        }
        self.send(Message::Response(request.client, answer, response));
    }

    fn on_release(&mut self, release: &Release<u8, char, char>) {
        let Some(server) = &mut self.server else {
            return;
        };
        let local = Nanos(server.clock.read(self.now));
        server.allocator.on_release(local, release);
        for (tenant, resource) in &release.resources {
            self.on(*resource).released((release.client, *tenant));
        }
    }

    fn on_response(
        &mut self,
        id: u8,
        answer: u64,
        response: &Response<char, char, u64, NanosDuration>,
    ) {
        let Some(member) = self.members.get_mut(&id) else {
            return;
        };
        let local = member.clock.read(self.now);
        let leases = |member: &Member| {
            let lease = |(tenant, resource): &(char, char)| {
                member.client.lease(Nanos(local), tenant, resource)
            };
            member.uses.iter().map(lease).collect::<Vec<_>>()
        };
        let before = leases(member);
        member.client.on_response(Nanos(local), response);
        let after = leases(member);
        // Each request gives another expiry, so a lease that is the same is
        // the old one: the client ignored the response.
        for (((tenant, resource), before), after) in member.uses.iter().zip(before).zip(after) {
            let Some(lease) = after.filter(|_| after != before) else {
                continue;
            };
            let (seq, sent) = member.asked.unwrap();
            assert_eq!(response.seq, seq, "I2: the answer to an older request");
            let key = (id, *tenant);
            self.checks.get_mut(resource).unwrap().applied(
                answer,
                key,
                sent,
                local,
                lease.capacity,
            );
            member.refreshed |= Some(seq) != member.before_round;
        }
    }

    fn poll(&mut self) {
        let mut requests = Vec::new();
        for member in self.members.values_mut() {
            let local = member.clock.read(self.now);
            if let Some(request) = member.client.poll(Nanos(local)) {
                member.asked = Some((request.seq, local));
                requests.push(request);
            }
        }
        for request in requests {
            self.send(Message::Request(request));
        }
    }

    /// Each client takes all that it can, at about every other step.
    fn work(&mut self) {
        for (&id, member) in &mut self.members {
            if self.dice.percent(50) {
                continue;
            }
            let local = member.clock.read(self.now);
            for (tenant, resource) in &member.uses {
                let checks = self.checks.get_mut(resource).unwrap();
                let key = (id, *tenant);
                let n = 1 + self.dice.up_to(3);
                let leased = member
                    .client
                    .lease(Nanos(local), tenant, resource)
                    .is_some();
                while member
                    .client
                    .try_acquire(Nanos(local), tenant, resource, n)
                    .is_ok()
                {
                    checks.admitted(key, self.now, local, leased, n);
                    if *resource == DISK {
                        *self.admitted.entry(key).or_default() += n;
                    }
                }
            }
        }
    }

    fn check(&mut self) {
        let mut held = 0;
        for (&id, member) in &mut self.members {
            let local = member.clock.read(self.now);
            for (tenant, resource) in &member.uses {
                let lease = member.client.lease(Nanos(local), tenant, resource);
                let limit = member.client.limit(Nanos(local), tenant, resource).unwrap();
                let checks = self.checks.get_mut(resource).unwrap();
                checks.observed((id, *tenant), local, lease.is_some(), limit);
                if *resource == DISK {
                    held += lease.map_or(0, |lease| lease.capacity);
                }
            }
        }
        self.peak = self.peak.max(held);

        let Some(server) = &mut self.server else {
            return;
        };
        let local = server.clock.read(self.now);
        // Optional, so only now and then.
        if self.dice.percent(10) {
            server.allocator.on_tick(Nanos(local));
        }
        for (resource, checks) in &mut self.checks {
            let status = server.allocator.status(Nanos(local), resource).unwrap();
            checks.books(self.now, local, status.sum_has, status.in_learning_mode);
        }
    }
}
