//! Roots on a ring, two leaves, their machines, the lists and the messages, moved by
//! hand. Each process has its own clock.

use sonnette_core::{
    Allocator, Client, ClientConfig, EqualWeights, FairShare, Nanos, NanosDuration, NodeConfig,
    Request, ResourceConfig, Response, Ring, RingNode, SavedResource, Timestamp,
};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;

pub type Name = &'static str;

pub const STEPS_PER_SECOND: u64 = 10;
const STEP: u64 = 1_000_000_000 / STEPS_PER_SECOND;
/// In steps.
pub const LEASE: u64 = 60 * STEPS_PER_SECOND;
/// Of the roots. The leaves give out half of it.
pub const REFRESH: u64 = 10 * STEPS_PER_SECOND;
pub const CAPACITY: u64 = 120;
/// Of a clock that is right, in parts per million, and the largest error.
pub const RIGHT: u64 = 1_000_000;
pub const DRIFT: u64 = 50_000;

pub const ROOTS: [Name; 4] = ["a1", "a2", "a3", "a4"];
/// With a1 to a3, a1 has `carts` and `events`, and a2 the others. a4 takes `carts` and
/// `users` when it joins (`docs/design/ring.md`, "What moves").
pub const RESOURCES: [Name; 4] = ["carts", "events", "orders", "users"];
pub const LEAVES: [u8; 2] = [100, 101];
/// Each has the leaf `id % 2` and the tenant `TENANTS[id]`.
pub const MACHINES: u8 = 4;
/// Tenant 0 has machines on both leaves.
const TENANTS: [u8; 4] = [0, 0, 0, 1];

type Root = Allocator<u8, u8, Name, u64, Nanos>;
type Leaf = RingNode<Name, u8, u8, Name, u64, Nanos>;
type Asks = Request<u8, u8, Name, u64>;
type Answer = Response<u8, Name, u64, NanosDuration>;
/// The delay of each message in steps, or a loss, in turn.
pub type Weather = Vec<Option<u64>>;

#[derive(Clone, Copy, Debug)]
struct Clock {
    origin: u64,
    rate: u64,
}

impl Clock {
    fn read(self, step: u64) -> Nanos {
        let run = u128::from(step * STEP) * u128::from(self.rate) / u128::from(RIGHT);
        Nanos(self.origin + u64::try_from(run).expect("a short run"))
    }
}

/// How long a root counts what it granted, on its own clock.
#[derive(Clone, Copy, Debug)]
struct Backed {
    by: Name,
    clock: Clock,
    until: Nanos,
}

impl Backed {
    fn holds(self, step: u64) -> bool {
        self.clock.read(step) <= self.until
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Process {
    Root(Name),
    Leaf(u8),
}

enum Event {
    ToRoot(Name, Asks),
    ToLeaf(u8, Asks),
    FromRoot(u8, Answer, Backed),
    /// With what backs each grant.
    FromLeaf(u8, Answer, BTreeMap<Name, Backed>),
    /// An index in `lists`.
    List(Process, usize),
    Crash(Process),
    /// With this list.
    Start(Process, usize),
    Wants(u8, Name, u64),
}

struct RunningRoot {
    root: Root,
    ring: Ring<Name>,
}

pub struct World {
    pub step: u64,
    clocks: BTreeMap<Process, Clock>,
    machine_clocks: Vec<Clock>,
    lists: Vec<Ring<Name>>,
    roots: BTreeMap<Name, RunningRoot>,
    leaves: BTreeMap<u8, Leaf>,
    machines: Vec<Client<u8, u8, Name, u64, Nanos>>,
    /// The last grant to each leaf that runs, by tenant and resource.
    leaf_backed: BTreeMap<(u8, u8, Name), Backed>,
    machine_backed: BTreeMap<(u8, Name), Backed>,
    events: BTreeMap<(u64, u64), Event>,
    numbers: u64,
    starts: u64,
    sent: usize,
    weather: Weather,
}

fn config(level: u32) -> ResourceConfig<u64, NanosDuration> {
    let (lease, refresh) = (NanosDuration(LEASE * STEP), NanosDuration(REFRESH * STEP));
    ResourceConfig::new(CAPACITY, Box::new(FairShare), lease, refresh)
        .expect("a valid configuration")
        .at_level(level)
}

impl World {
    /// All of it starts at once: the roots, the leaves and the machines, with the first
    /// list. `rates` has a clock for each process, used in turn.
    pub fn new(roots: &[Name], wants: &[[u64; 4]], rates: &[u64]) -> Self {
        let mut rates = rates.iter().copied().cycle().zip(1..);
        let mut clock = || {
            let (rate, number) = rates.next().expect("it has no end");
            let origin = 1_000_000 * STEP * number;
            Clock { origin, rate }
        };
        let processes = ROOTS.map(Process::Root).into_iter();
        let processes = processes.chain(LEAVES.map(Process::Leaf));
        let mut world = Self {
            step: 0,
            clocks: processes.map(|process| (process, clock())).collect(),
            machine_clocks: (0..MACHINES).map(|_| clock()).collect(),
            lists: Vec::new(),
            roots: BTreeMap::new(),
            leaves: BTreeMap::new(),
            machines: Vec::new(),
            leaf_backed: BTreeMap::new(),
            machine_backed: BTreeMap::new(),
            events: BTreeMap::new(),
            numbers: 0,
            starts: 0,
            sent: 0,
            weather: vec![Some(0)],
        };
        let list = world.new_list(roots);
        for process in world.clocks.keys().copied().collect::<Vec<_>>() {
            world.start(0, process, list);
        }
        for (id, wants) in (0..MACHINES).zip(wants) {
            let now = world.machine_clocks[usize::from(id)].read(0);
            let mut machine = Client::new(id, ClientConfig::default());
            for (resource, wants) in RESOURCES.into_iter().zip(wants) {
                machine.add(now, TENANTS[usize::from(id)], resource, *wants);
            }
            world.machines.push(machine);
        }
        world
    }

    pub fn set_weather(&mut self, weather: Weather) {
        self.weather = weather;
    }

    /// The program makes a list, and nobody has it yet. Returns its index.
    pub fn new_list(&mut self, names: &[Name]) -> usize {
        let version = 1 + self.lists.len() as u64;
        let roots = names.iter().map(|name| (*name, NonZeroU16::MIN));
        self.lists.push(Ring::new(version, roots));
        self.lists.len() - 1
    }

    /// The list reaches a process in `delay` steps.
    pub fn bring(&mut self, delay: u64, to: Process, list: usize) {
        self.at(delay, Event::List(to, list));
    }

    pub fn crash(&mut self, delay: u64, process: Process) {
        self.at(delay, Event::Crash(process));
    }

    /// A new process, which knows nothing but the list.
    pub fn start(&mut self, delay: u64, process: Process, list: usize) {
        self.at(delay, Event::Start(process, list));
    }

    pub fn set_wants(&mut self, delay: u64, machine: u8, resource: Name, wants: u64) {
        self.at(delay, Event::Wants(machine, resource, wants));
    }

    pub fn run(&mut self, steps: u64) {
        self.run_with(steps, |_| {});
    }

    pub fn run_with(&mut self, steps: u64, check: impl Fn(&Self)) {
        for _ in 0..steps {
            self.settle();
            self.check_backed();
            check(self);
            self.step += 1;
        }
    }

    /// What each machine holds of a resource, in order.
    pub fn held(&self, resource: Name) -> Vec<Option<u64>> {
        let lease = |id: usize| {
            let now = self.machine_clocks[id].read(self.step);
            self.machines[id].lease(now, &TENANTS[id], &resource)
        };
        let ids = 0..usize::from(MACHINES);
        ids.map(|id| lease(id).map(|lease| lease.capacity))
            .collect()
    }

    pub fn all_held(&self) -> Vec<Vec<Option<u64>>> {
        RESOURCES.map(|resource| self.held(resource)).to_vec()
    }

    pub fn total(&self, resource: Name) -> u64 {
        self.held(resource).into_iter().flatten().sum()
    }

    /// What each tenant holds of each resource.
    pub fn shares(&self) -> BTreeMap<(Name, u8), u64> {
        let mut shares = BTreeMap::new();
        for resource in RESOURCES {
            for (tenant, held) in TENANTS.into_iter().zip(self.held(resource)) {
                *shares.entry((resource, tenant)).or_default() += held.unwrap_or(0);
            }
        }
        shares
    }

    /// `docs/design/invariants.md`, O4: every lease of a leaf is from the owner by the
    /// last list.
    pub fn check_one_owner(&self) {
        let list = self.lists.last().expect("the first one");
        for (&(leaf, tenant, resource), backed) in &self.leaf_backed {
            if self.leaf_holds(leaf, tenant, resource) {
                let owner = list.owner(resource);
                assert_eq!(owner, Some(&backed.by), "{leaf} on {resource}");
            }
        }
    }

    fn leaf_holds(&self, leaf: u8, tenant: u8, resource: Name) -> bool {
        let now = self.clocks[&Process::Leaf(leaf)].read(self.step);
        let node = self.leaves.get(&leaf);
        node.is_some_and(|it| {
            it.allocator()
                .parent_lease(now, &tenant, &resource)
                .is_some()
        })
    }

    /// `docs/design/invariants.md`, T1 and T3, whoever granted it and whatever became
    /// of the processes: while a leaf or a machine holds a lease, the root that granted
    /// the one behind it would still count that.
    fn check_backed(&self) {
        for (&(leaf, tenant, resource), backed) in &self.leaf_backed {
            assert!(
                backed.holds(self.step) || !self.leaf_holds(leaf, tenant, resource),
                "leaf {leaf} on {resource} at {}",
                self.step
            );
        }
        for resource in RESOURCES {
            for (id, held) in (0..MACHINES).zip(self.held(resource)) {
                assert!(
                    held.is_none() || self.machine_backed[&(id, resource)].holds(self.step),
                    "machine {id} on {resource} at {}",
                    self.step
                );
            }
        }
    }

    fn at(&mut self, delay: u64, event: Event) {
        self.numbers += 1;
        self.events.insert((self.step + delay, self.numbers), event);
    }

    fn send(&mut self, event: Event) {
        let delay = self.weather[self.sent % self.weather.len()];
        self.sent += 1;
        if let Some(delay) = delay {
            self.at(delay, event);
        }
    }

    /// Does all that is due now, also what follows from it at once.
    fn settle(&mut self) {
        loop {
            while let Some(first) = self.events.first_entry() {
                if first.key().0 > self.step {
                    break;
                }
                let event = first.remove();
                self.on(event);
            }
            let mut asks = Vec::new();
            for (id, machine) in (0..MACHINES).zip(&mut self.machines) {
                let now = self.machine_clocks[usize::from(id)].read(self.step);
                let request = machine.poll(now);
                asks.extend(request.map(|it| Event::ToLeaf(LEAVES[usize::from(id % 2)], it)));
            }
            for (id, leaf) in &mut self.leaves {
                let now = self.clocks[&Process::Leaf(*id)].read(self.step);
                while let Some((root, request)) = leaf.poll(now) {
                    asks.push(Event::ToRoot(root, request));
                }
            }
            if asks.is_empty() {
                return;
            }
            for ask in asks {
                self.send(ask);
            }
        }
    }

    fn on(&mut self, event: Event) {
        match event {
            Event::ToRoot(name, request) => {
                let clock = self.clocks[&Process::Root(name)];
                let now = clock.read(self.step);
                let Some(running) = self.roots.get_mut(name) else {
                    return;
                };
                let answer = running.root.on_request(now, &request);
                let backed = Backed {
                    by: name,
                    clock,
                    until: now.saturating_add(NanosDuration(LEASE * STEP)),
                };
                self.send(Event::FromRoot(request.client, answer, backed));
            }
            Event::FromRoot(id, answer, backed) => self.on_leaf_answer(id, &answer, backed),
            Event::ToLeaf(id, request) => {
                let now = self.clocks[&Process::Leaf(id)].read(self.step);
                let Some(leaf) = self.leaves.get_mut(&id) else {
                    return;
                };
                let answer = leaf.on_request(now, &request);
                let backed = |(tenant, resource)| self.leaf_backed[&(id, tenant, resource)];
                let grants = answer.grants.iter();
                let backed = grants
                    .map(|it| (it.resource, backed((it.tenant, it.resource))))
                    .collect();
                self.send(Event::FromLeaf(request.client, answer, backed));
            }
            Event::FromLeaf(id, answer, backed) => {
                let i = usize::from(id);
                let now = self.machine_clocks[i].read(self.step);
                let before = RESOURCES.map(|it| self.machines[i].lease(now, &TENANTS[i], &it));
                self.machines[i].on_response(now, &answer);
                for (resource, before) in RESOURCES.into_iter().zip(before) {
                    // Each request gives another end, so this one is new.
                    let lease = self.machines[i].lease(now, &TENANTS[i], &resource);
                    if lease.is_some() && lease != before {
                        self.machine_backed.insert((id, resource), backed[resource]);
                    }
                }
            }
            Event::List(process, list) => self.on_list(process, list),
            Event::Crash(Process::Root(name)) => {
                self.roots.remove(name);
            }
            Event::Crash(Process::Leaf(id)) => {
                self.leaves.remove(&id);
                self.leaf_backed.retain(|(leaf, _, _), _| *leaf != id);
            }
            Event::Start(process, list) => self.on_start(process, list),
            Event::Wants(id, resource, wants) => {
                let i = usize::from(id);
                let now = self.machine_clocks[i].read(self.step);
                self.machines[i].set_wants(now, &TENANTS[i], &resource, wants);
            }
        }
    }

    fn on_leaf_answer(&mut self, id: u8, answer: &Answer, backed: Backed) {
        let now = self.clocks[&Process::Leaf(id)].read(self.step);
        let Some(leaf) = self.leaves.get_mut(&id) else {
            return;
        };
        // Only a grant that the leaf takes changes its lease.
        let lease = |leaf: &Leaf, (tenant, resource): (u8, Name)| {
            leaf.allocator().parent_lease(now, &tenant, &resource)
        };
        let keys = answer.grants.iter().map(|it| (it.tenant, it.resource));
        let keys: BTreeSet<(u8, Name)> = keys.collect();
        let before: Vec<_> = keys.iter().map(|key| lease(leaf, *key)).collect();
        leaf.on_response(now, answer);
        for (key, before) in keys.into_iter().zip(before) {
            let after = lease(leaf, key);
            if after.is_some() && after != before {
                let owner = leaf.ring().owner(key.1);
                assert_eq!(owner, Some(&backed.by), "O1, by the list of the leaf");
                self.leaf_backed.insert((id, key.0, key.1), backed);
            }
        }
    }

    fn on_list(&mut self, process: Process, list: usize) {
        let now = self.clocks[&process].read(self.step);
        match process {
            Process::Leaf(id) => {
                if let Some(leaf) = self.leaves.get_mut(&id) {
                    leaf.set_ring(now, self.lists[list].clone());
                }
            }
            Process::Root(name) => {
                let Some(running) = self.roots.get_mut(name) else {
                    return;
                };
                // A root goes through every list, in order.
                for next in &self.lists[..=list] {
                    let Some(moves) = running.ring.moves(next, &name, RESOURCES) else {
                        continue;
                    };
                    for resource in &moves.given_up {
                        running.root.give_up(resource);
                    }
                    for resource in moves.gained {
                        let saved = SavedResource::default();
                        running.root.take_over(now, resource, config(0), saved);
                    }
                    running.ring = next.clone();
                }
            }
        }
    }

    fn on_start(&mut self, process: Process, list: usize) {
        let now = self.clocks[&process].read(self.step);
        let ring = self.lists[list].clone();
        match process {
            Process::Root(name) => {
                let mut root = Allocator::new(now, EqualWeights);
                for resource in RESOURCES {
                    if ring.owner(resource) == Some(&name) {
                        root.set_resource(now, resource, config(0));
                    }
                }
                self.roots.insert(name, RunningRoot { root, ring });
            }
            Process::Leaf(id) => {
                self.starts += 1;
                let above = NodeConfig::default().with_first_seq(self.starts * 1_000_000);
                let mut leaf = RingNode::new(now, id, above, ring);
                for resource in RESOURCES {
                    leaf.set_resource(now, resource, config(1));
                }
                self.leaves.insert(id, leaf);
                self.leaf_backed.retain(|(leaf, _, _), _| *leaf != id);
            }
        }
    }
}
