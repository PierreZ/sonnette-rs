//! The program around the library: it brings the lists to the processes and moves
//! the messages. It checks the invariants after each step.

use sonnette::prelude::*;
use sonnette::{MemoryStorage, Response, Ring, RingClient, SavedResource, StoredAllocator};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

pub type Name = &'static str;

pub const SECOND: u64 = 1_000_000_000;
/// The lease length, the refresh interval and the capacity of every resource.
pub const LEASE: u64 = 60 * SECOND;
pub const REFRESH: u64 = 10 * SECOND;
pub const CAPACITY: u64 = 120;
/// Of a clock that is right, in parts per million, and the largest error.
pub const RIGHT: u64 = 1_000_000;
pub const DRIFT: u64 = 50_000;

/// With three allocators, a1 has `events` and `carts`, and a2 has `orders` and
/// `users` (`docs/design/ring.md`, "What moves").
pub const RESOURCES: [Name; 4] = ["carts", "events", "orders", "users"];

/// How long a lease can last on any clock: `L / (1 − ρ)`.
pub const LONGEST: u64 = LEASE * RIGHT / (RIGHT - DRIFT) + 1;

fn done<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("nothing here waits"),
    }
}

/// The clock of one process: `origin + world × rate`.
#[derive(Clone, Copy, Debug)]
struct Clock {
    origin: u64,
    rate: u64,
}

impl Clock {
    /// Each one has another origin.
    fn new(number: usize, rate: u64) -> Self {
        let origin = 1_000 * SECOND * (1 + number as u64);
        Self { origin, rate }
    }

    fn read(self, world: u64) -> Nanos {
        let run = u128::from(world) * u128::from(self.rate) / u128::from(RIGHT);
        Nanos(self.origin + u64::try_from(run).expect("a short run"))
    }

    /// The first world time at which the clock shows `local`.
    fn when(self, local: Nanos) -> u64 {
        let run = u128::from(local.0.saturating_sub(self.origin)) * u128::from(RIGHT);
        u64::try_from(run.div_ceil(u128::from(self.rate))).expect("a short run")
    }
}

type Storage = MemoryStorage<u8, u8, Name>;

/// An allocator, with or without a storage.
enum Server {
    Plain(Allocator<u8, u8, Name>),
    Stored(Box<StoredAllocator<u8, u8, Name, Storage>>),
}

struct Node {
    clock: Clock,
    ring: Ring<Name>,
    server: Server,
}

fn config() -> ResourceConfig {
    let (lease, refresh) = (NanosDuration(LEASE), NanosDuration(REFRESH));
    ResourceConfig::new(CAPACITY, Box::new(FairShare), lease, refresh).expect("it is valid")
}

impl Node {
    /// It owns nothing before its first list.
    fn new(now: Nanos, clock: Clock, storage: Option<&Storage>) -> Self {
        let server = match storage {
            None => Server::Plain(Allocator::new(now, EqualWeights)),
            Some(storage) => {
                let allocator = StoredAllocator::new(now, EqualWeights, storage.clone());
                Server::Stored(Box::new(allocator))
            }
        };
        let ring = Ring::new(0, []);
        Self {
            clock,
            ring,
            server,
        }
    }

    /// What a program does with a new list, on an allocator.
    fn set_ring(&mut self, now: Nanos, me: Name, next: Ring<Name>) {
        let Some(moves) = self.ring.moves(&next, &me, RESOURCES) else {
            return;
        };
        match &mut self.server {
            Server::Plain(allocator) => {
                for resource in &moves.given_up {
                    allocator.give_up(resource);
                }
                for resource in moves.gained {
                    allocator.take_over(now, resource, config(), SavedResource::default());
                }
            }
            Server::Stored(allocator) => {
                allocator.set_list_version(next.version());
                for resource in &moves.given_up {
                    allocator.give_up(resource);
                }
                for resource in moves.gained {
                    allocator.set_resource(now, resource, config());
                }
            }
        }
        self.ring = next;
    }

    /// From time to time.
    fn load(&mut self, now: Nanos) {
        if let Server::Stored(allocator) = &mut self.server {
            for load in allocator.loads() {
                let resource = load.resources[0];
                done(allocator.load(|| now, &resource)).expect("the storage works");
            }
        }
    }

    fn answer(&mut self, now: Nanos, request: &Request<u8, u8, Name>) -> Response<u8, Name> {
        match &mut self.server {
            Server::Plain(allocator) => allocator.on_request(now, request),
            Server::Stored(allocator) => {
                done(allocator.on_request(now, request)).expect("the storage works")
            }
        }
    }

    fn is_learning(&self, now: Nanos, resource: Name) -> Option<bool> {
        let allocator = match &self.server {
            Server::Plain(allocator) => allocator,
            Server::Stored(allocator) => allocator.allocator(),
        };
        let status = allocator.status(now, &resource)?;
        Some(status.in_learning_mode)
    }
}

/// A lease as its allocator counts it.
#[derive(Clone, Copy, Debug)]
struct Granted {
    by: Name,
    clock: Clock,
    capacity: u64,
    /// On the clock of the allocator.
    expiry: Nanos,
}

struct Member {
    clock: Clock,
    client: RingClient<Name, u8, u8, Name, Pessimistic>,
    /// The grant behind each lease.
    grants: BTreeMap<Name, Granted>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Process {
    Allocator(Name),
    Client(u8),
}

#[derive(Clone)]
enum Event {
    Request(Name, Request<u8, u8, Name>),
    Response(u8, Response<u8, Name>, Granted),
    /// An index in `lists`. An allocator that does not run starts with it.
    List(Process, usize),
    Wants(u8, Name, u64),
    Crash(Name),
}

/// How the messages travel. Each number is used in turn: a delay in milliseconds,
/// or `None` for a message that is lost.
pub type Weather = Vec<Option<u64>>;

pub struct World {
    pub now: u64,
    storage: Option<Storage>,
    weather: Weather,
    sent: usize,
    /// By time, then in the order of sending.
    events: BTreeMap<(u64, usize), Event>,
    numbers: usize,
    /// The rates of the clocks, used in turn.
    rates: Vec<u64>,
    lists: Vec<Ring<Name>>,
    nodes: BTreeMap<Name, Node>,
    /// They do not start again.
    dead: BTreeSet<Name>,
    members: BTreeMap<u8, Member>,
    /// The latest grant of each allocator to each client, whatever became of the
    /// allocator.
    books: BTreeMap<(Name, Name, u8), Granted>,
    /// The most that the clients held of one resource, since the last reset.
    pub peak: u64,
    /// How many leases ended without a new one, since the last reset.
    pub lost: usize,
}

impl World {
    /// The first list, at every allocator in it.
    pub fn new(names: &[Name], stored: bool, weather: Weather, rates: Vec<u64>) -> Self {
        let mut world = Self {
            now: 0,
            storage: stored.then(Storage::default),
            weather,
            sent: 0,
            events: BTreeMap::new(),
            numbers: 0,
            rates,
            lists: Vec::new(),
            nodes: BTreeMap::new(),
            dead: BTreeSet::new(),
            members: BTreeMap::new(),
            books: BTreeMap::new(),
            peak: 0,
            lost: 0,
        };
        world.new_list(names);
        for name in names {
            world.bring(0, Process::Allocator(name), 0);
        }
        world
    }

    /// Without a delay, a loss or a clock that is wrong.
    pub fn calm(names: &[Name], stored: bool) -> Self {
        Self::new(names, stored, vec![Some(0)], vec![RIGHT])
    }

    /// An allocator that has no list yet. It answers, and grants nothing.
    pub fn start(&mut self, name: Name) {
        let clock = self.clock();
        let node = Node::new(clock.read(self.now), clock, self.storage.as_ref());
        self.nodes.insert(name, node);
    }

    /// The program makes a list, and nobody has it yet. Returns its index.
    pub fn new_list(&mut self, names: &[Name]) -> usize {
        let version = 1 + self.lists.len() as u64;
        let allocators = names.iter().map(|name| (*name, NonZeroU16::MIN));
        self.lists.push(Ring::new(version, allocators));
        self.lists.len() - 1
    }

    /// The list reaches a process in `delay` from now.
    pub fn bring(&mut self, delay: u64, to: Process, list: usize) {
        self.at(delay, Event::List(to, list));
    }

    pub fn crash(&mut self, name: Name) {
        self.at(0, Event::Crash(name));
    }

    pub fn set_wants(&mut self, delay: u64, id: u8, resource: Name, wants: u64) {
        self.at(delay, Event::Wants(id, resource, wants));
    }

    /// A client with the first list, which wants this much of each resource.
    pub fn join(&mut self, id: u8, list: usize, wants: [u64; 4]) {
        let clock = self.clock();
        let config = ClientConfig::default().with_fallback(Pessimistic);
        let mut client = RingClient::new(id, config, self.lists[list].clone());
        for (resource, wants) in RESOURCES.into_iter().zip(wants) {
            client.add(clock.read(self.now), 0, resource, wants);
        }
        let grants = BTreeMap::new();
        let member = Member {
            clock,
            client,
            grants,
        };
        self.members.insert(id, member);
    }

    pub fn reset(&mut self) {
        (self.peak, self.lost) = (0, 0);
    }

    pub fn run(&mut self, time: u64) {
        let end = self.now + time;
        while self.now < end {
            self.now = self.next_step().clamp(self.now + 1, end);
            self.settle();
            self.check();
        }
    }

    /// What each client holds, in order.
    pub fn held(&self, resource: Name) -> Vec<Option<u64>> {
        let members = self.members.values();
        let lease = |it: &Member| it.client.lease(it.clock.read(self.now), &0, &resource);
        members
            .map(|member| lease(member).map(|lease| lease.capacity))
            .collect()
    }

    /// Whether the allocator learns this resource, or `None` if it does not serve
    /// it.
    pub fn is_learning(&self, name: Name, resource: Name) -> Option<bool> {
        let node = self.nodes.get(name)?;
        node.is_learning(node.clock.read(self.now), resource)
    }

    /// Checks O4: every lease is from the owner by the last list.
    pub fn check_one_owner(&self) {
        let list = self.lists.last().expect("the first one");
        for (id, member) in &self.members {
            for resource in RESOURCES {
                if member.has_lease(self.now, resource) {
                    let by = member.grants[resource].by;
                    assert_eq!(Some(&by), list.owner(resource), "O4: {id} on {resource}");
                }
            }
        }
    }

    fn clock(&mut self) -> Clock {
        let number = self.number();
        Clock::new(number, self.rates[number % self.rates.len()])
    }

    fn number(&mut self) -> usize {
        self.numbers += 1;
        self.numbers
    }

    fn at(&mut self, delay: u64, event: Event) {
        let number = self.number();
        self.events.insert((self.now + delay, number), event);
    }

    fn send(&mut self, event: Event) {
        let delay = self.weather[self.sent % self.weather.len()];
        self.sent += 1;
        if let Some(delay) = delay {
            self.at(delay * SECOND / 1_000, event);
        }
    }

    fn next_step(&self) -> u64 {
        let mut next = self.now + SECOND;
        if let Some(((at, _), _)) = self.events.first_key_value() {
            next = next.min(*at);
        }
        for member in self.members.values() {
            if let Some(at) = member.client.next_poll(member.clock.read(self.now)) {
                next = next.min(member.clock.when(at));
            }
        }
        next
    }

    /// Does all that is due now, also what follows from it at once.
    fn settle(&mut self) {
        loop {
            while let Some(first) = self.events.first_entry() {
                if first.key().0 > self.now {
                    break;
                }
                let event = first.remove();
                self.on(event);
            }
            for node in self.nodes.values_mut() {
                node.load(node.clock.read(self.now));
            }
            let mut requests = Vec::new();
            for member in self.members.values_mut() {
                let local = member.clock.read(self.now);
                while let Some((to, request)) = member.client.poll(local) {
                    requests.push(Event::Request(to, request));
                }
            }
            if requests.is_empty() {
                return;
            }
            for request in requests {
                self.send(request);
            }
        }
    }

    fn on(&mut self, event: Event) {
        match event {
            Event::Request(to, request) => self.on_request(to, &request),
            Event::Response(id, response, granted) => self.on_response(id, &response, granted),
            Event::List(Process::Allocator(name), list) => self.on_list(name, list),
            Event::List(Process::Client(id), list) => {
                if let Some(member) = self.members.get_mut(&id) {
                    let list = self.lists[list].clone();
                    member.client.set_ring(member.clock.read(self.now), list);
                }
            }
            Event::Wants(id, resource, wants) => {
                if let Some(member) = self.members.get_mut(&id) {
                    let local = member.clock.read(self.now);
                    member.client.set_wants(local, &0, &resource, wants);
                }
            }
            Event::Crash(name) => {
                self.nodes.remove(name);
                self.dead.insert(name);
            }
        }
    }

    fn on_list(&mut self, name: Name, list: usize) {
        if self.dead.contains(name) {
            return;
        }
        if !self.nodes.contains_key(name) {
            self.start(name);
        }
        let node = self.nodes.get_mut(name).expect("it runs");
        let local = node.clock.read(self.now);
        // Also the ones that it has missed: another allocator may have had a
        // resource in between. One that starts has missed nothing.
        let seen = usize::try_from(node.ring.version()).expect("a few lists");
        let first = if seen == 0 { list } else { seen.min(list) };
        for next in &self.lists[first..=list] {
            node.set_ring(local, name, next.clone());
        }
        node.load(local);
    }

    fn on_request(&mut self, to: Name, request: &Request<u8, u8, Name>) {
        let Some(node) = self.nodes.get_mut(to) else {
            return;
        };
        let local = node.clock.read(self.now);
        let response = node.answer(local, request);
        let granted = |capacity| Granted {
            by: to,
            clock: node.clock,
            capacity,
            expiry: Nanos(local.0 + LEASE),
        };
        for grant in &response.grants {
            // O1, by the list that the allocator has now.
            assert_eq!(node.ring.owner(grant.resource), Some(&to), "O1");
            let key = (to, grant.resource, request.client);
            self.books.insert(key, granted(grant.capacity));
        }
        let event = Event::Response(request.client, response, granted(0));
        self.send(event);
    }

    fn on_response(&mut self, id: u8, response: &Response<u8, Name>, granted: Granted) {
        let Some(member) = self.members.get_mut(&id) else {
            return;
        };
        let local = member.clock.read(self.now);
        let leases =
            |member: &Member| RESOURCES.map(|resource| member.client.lease(local, &0, &resource));
        let before = leases(member);
        member.client.on_response(local, response);
        let after = leases(member);
        for (i, resource) in RESOURCES.into_iter().enumerate() {
            // Each request gives another expiry, so this one is new.
            if let Some(lease) = after[i].filter(|_| after[i] != before[i]) {
                let capacity = lease.capacity;
                let owner = member.client.ring().owner(resource);
                assert_eq!(owner, Some(&granted.by), "O1, by the list of the client");
                member.grants.insert(
                    resource,
                    Granted {
                        capacity,
                        ..granted
                    },
                );
            }
        }
    }

    fn check(&mut self) {
        for resource in RESOURCES {
            let mut held = 0;
            for (id, member) in &mut self.members {
                if member.has_lease(self.now, resource) {
                    let granted = member.grants[resource];
                    held += granted.capacity;
                    // I2: the allocator counts it for at least as long.
                    let local = granted.clock.read(self.now);
                    assert!(local <= granted.expiry, "I2: {id} on {resource}");
                } else if member.grants.remove(resource).is_some() {
                    self.lost += 1;
                }
            }
            self.peak = self.peak.max(held);
        }
    }

    /// The largest part of O3, for messages with no delay and no loss: what is out is
    /// in the books of the allocators that granted it.
    pub fn check_books(&self) {
        for resource in RESOURCES {
            let held: u64 = self.held(resource).into_iter().flatten().sum();
            let books = self.books.iter().filter(|((_, of, _), granted)| {
                *of == resource && granted.clock.read(self.now) <= granted.expiry
            });
            let books: u64 = books.map(|(_, granted)| granted.capacity).sum();
            assert!(
                held <= books,
                "O3: {held} of {resource}, {books} in the books"
            );
        }
    }
}

impl Member {
    fn has_lease(&self, now: u64, resource: Name) -> bool {
        let lease = self.client.lease(self.clock.read(now), &0, &resource);
        lease.is_some()
    }
}
