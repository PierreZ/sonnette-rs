//! A root, nodes, machines and the messages between them, moved by hand.
//!
//! All clocks agree here: `drift.rs` has the others.

use sonnette_core::{
    Allocator, Client, ClientConfig, Drf, EqualWeights, FairShare, Nanos, NanosDuration, Node,
    NodeConfig, Request, ResourceConfig, Response,
};
use std::collections::BTreeMap;

pub const ROOT: u8 = 255;
/// All tenants that a test uses.
const TENANTS: [char; 6] = ['a', 'b', 'c', 'x', 'y', 'z'];
/// Nodes have identifiers from here on, machines below.
pub const NODES: u8 = 100;
const MILLIS: u64 = 1_000_000;
/// The time between two steps.
pub const STEP: u64 = 100 * MILLIS;
pub const SECOND: u64 = 1_000 * MILLIS;
pub const LEASE: u64 = 60 * SECOND;
/// The shortest time between two requests of a client.
const FLOOR: u64 = 5 * SECOND;

type Root = Allocator<u8, char, char, u64, Nanos>;
type Asks = Request<u8, char, char, u64>;
type Answer = Response<char, char, u64, NanosDuration>;
/// What a machine wants: tenant, resource, units per second.
pub type Want = (char, char, u64);

enum Message {
    Ask { to: u8, request: Asks },
    Tell { to: u8, answer: Answer },
}

struct Middle {
    parent: u8,
    /// The number of steps to the root.
    level: u32,
    /// `None` while it is down.
    node: Option<Node<u8, char, char, u64, Nanos>>,
    starts: u64,
}

struct Machine {
    parent: u8,
    client: Client<u8, char, char, u64, Nanos>,
}

/// What the harness knows of one tenant and resource in a node.
#[derive(Clone, Copy, Default)]
struct Cut {
    capacity: u64,
    /// When the capacity went down last.
    at: u64,
}

pub struct World {
    pub now: u64,
    capacities: Vec<(char, u64)>,
    /// The refresh interval of the root, in seconds.
    refresh: u64,
    root: Option<Root>,
    middle: BTreeMap<u8, Middle>,
    machines: BTreeMap<u8, Machine>,
    network: BTreeMap<(u64, u64), Message>,
    sent: u64,
    /// The delay of each message in steps, or a loss, in turn.
    fates: Vec<Option<u64>>,
    cuts: BTreeMap<(u8, char, char), Cut>,
    /// The longest that a node had more out than its capacity, after the last cut.
    /// By the level of the node.
    pub longest_shortfall: BTreeMap<u32, u64>,
    /// The most that the machines held together of the first resource.
    pub peak: u64,
}

impl World {
    /// A tree that has been up for so long that nothing learns. `nodes` has each node
    /// with its parent, parents first.
    pub fn new(capacities: &[(char, u64)], refresh: u64, nodes: &[(u8, u8)]) -> Self {
        let mut world = Self {
            now: 0,
            capacities: capacities.to_vec(),
            refresh,
            root: None,
            middle: BTreeMap::new(),
            machines: BTreeMap::new(),
            network: BTreeMap::new(),
            sent: 0,
            fates: vec![Some(0)],
            cuts: BTreeMap::new(),
            longest_shortfall: BTreeMap::new(),
            peak: 0,
        };
        world.start(ROOT);
        for &(id, parent) in nodes {
            let level = 1 + world.middle.get(&parent).map_or(0, |it| it.level);
            let middle = Middle {
                parent,
                level,
                node: None,
                starts: 0,
            };
            world.middle.insert(id, middle);
            world.start(id);
        }
        world.now = LEASE + SECOND;
        world
    }

    /// Messages take these times from now on.
    pub fn set_fates(&mut self, fates: Vec<Option<u64>>) {
        self.fates = fates;
    }

    fn config(&self, capacity: u64, level: u32) -> ResourceConfig<u64, NanosDuration> {
        let refresh = NanosDuration::from_secs(self.refresh);
        ResourceConfig::new(capacity, Box::new(FairShare), NanosDuration(LEASE), refresh)
            .expect("a valid configuration")
            .at_level(level)
    }

    /// The names of the resources, if there are several: a group.
    fn group(&self) -> Option<Vec<char>> {
        let names: Vec<char> = self.capacities.iter().map(|it| it.0).collect();
        (names.len() > 1).then_some(names)
    }

    /// A new process, which knows nothing.
    pub fn start(&mut self, id: u8) {
        let now = Nanos(self.now);
        if id == ROOT {
            let mut root = Allocator::new(now, EqualWeights);
            for &(name, capacity) in &self.capacities {
                root.set_resource(now, name, self.config(capacity, 0));
            }
            if let Some(group) = self.group() {
                root.set_group(group, Box::new(Drf));
            }
            self.root = Some(root);
            return;
        }
        let (level, starts) = (self.middle[&id].level, self.middle[&id].starts);
        let first_seq = starts * 1_000_000;
        let mut node = Node::new(now, id, NodeConfig::default().with_first_seq(first_seq));
        for &(name, _) in &self.capacities {
            // The capacity of a node comes from its parent, not from here.
            node.set_resource(now, name, self.config(u64::MAX, level));
        }
        if let Some(group) = self.group() {
            node.set_group(group, Box::new(Drf));
        }
        let middle = self.middle.get_mut(&id).expect("a node");
        middle.node = Some(node);
        middle.starts += 1;
    }

    pub fn crash(&mut self, id: u8) {
        if id == ROOT {
            self.root = None;
        } else {
            self.middle.get_mut(&id).expect("a node").node = None;
        }
    }

    /// A machine that starts, or its new wants.
    pub fn wants(&mut self, id: u8, parent: u8, wants: &[Want]) {
        let now = Nanos(self.now);
        let machine = self.machines.entry(id).or_insert_with(|| Machine {
            parent,
            client: Client::new(id, ClientConfig::default()),
        });
        assert_eq!(machine.parent, parent, "a machine stays at its leaf");
        for &(tenant, resource, wants) in wants {
            if !machine.client.add(now, tenant, resource, wants) {
                machine.client.set_wants(now, &tenant, &resource, wants);
            }
        }
    }

    fn send(&mut self, message: Message) {
        let index = usize::try_from(self.sent).expect("few messages") % self.fates.len();
        self.sent += 1;
        if let Some(delay) = self.fates[index] {
            let at = self.now + delay * STEP;
            self.network.insert((at, self.sent), message);
        }
    }

    fn deliver(&mut self, message: Message) {
        let now = Nanos(self.now);
        match message {
            Message::Ask { to, request } => {
                let answer = if to == ROOT {
                    self.root.as_mut().map(|it| it.on_request(now, &request))
                } else {
                    let node = self.middle.get_mut(&to).and_then(|it| it.node.as_mut());
                    node.map(|it| it.on_request(now, &request))
                };
                let to = request.client;
                if let Some(answer) = answer {
                    self.send(Message::Tell { to, answer });
                }
            }
            Message::Tell { to, answer } => {
                if let Some(machine) = self.machines.get_mut(&to) {
                    machine.client.on_response(now, &answer);
                } else if let Some(node) = self.middle.get_mut(&to).and_then(|it| it.node.as_mut())
                {
                    node.on_response(now, &answer);
                }
            }
        }
    }

    /// Lets this much time pass.
    pub fn run(&mut self, time: u64) {
        let end = self.now + time;
        while self.now < end {
            self.now += STEP;
            let changed = self.settle();
            // Without a message only the end of a lease changes something.
            if changed || self.now.is_multiple_of(SECOND) {
                self.check();
            }
        }
    }

    /// All that happens now, until nothing is left to do. Returns whether a message
    /// arrived.
    fn settle(&mut self) -> bool {
        let now = Nanos(self.now);
        let mut changed = false;
        loop {
            let mut asks = Vec::new();
            for machine in self.machines.values_mut() {
                let due = machine.client.next_poll(now) == Some(now);
                let request = machine.client.poll(now);
                assert_eq!(due, request.is_some());
                asks.extend(request.map(|request| (machine.parent, request)));
            }
            for middle in self.middle.values_mut() {
                let Some(node) = &mut middle.node else {
                    continue;
                };
                let due = node.next_poll(now).is_some_and(|at| at <= now);
                let request = node.poll(now);
                assert!(due || request.is_none(), "`next_poll` missed a request");
                asks.extend(request.map(|request| (middle.parent, request)));
            }
            for (to, request) in asks {
                self.send(Message::Ask { to, request });
            }
            let later = self.network.split_off(&(self.now + 1, 0));
            let arrived = std::mem::replace(&mut self.network, later);
            if arrived.is_empty() {
                return changed;
            }
            changed = true;
            for message in arrived.into_values() {
                self.deliver(message);
            }
        }
    }

    /// What a machine holds for a tenant.
    pub fn held(&self, machine: u8, tenant: char, resource: char) -> u64 {
        let client = &self.machines[&machine].client;
        let lease = client.lease(Nanos(self.now), &tenant, &resource);
        lease.map_or(0, |lease| lease.capacity)
    }

    /// What each machine holds for a tenant, in order.
    pub fn all_held(&self, tenant: char, resource: char) -> Vec<u64> {
        let ids = self.machines.keys();
        ids.map(|id| self.held(*id, tenant, resource)).collect()
    }

    pub fn total_held(&self, resource: char) -> u64 {
        let of = |tenant| self.all_held(tenant, resource).into_iter().sum::<u64>();
        TENANTS.into_iter().map(of).sum()
    }

    /// The books of a node or of the root: tenant, child, capacity.
    fn books(&self, id: u8, resource: char) -> Vec<(char, u8, u64)> {
        let mut books = Vec::new();
        let list = |tenant: &char, child: &u8, lease: &sonnette_core::StoredLease<u64, Nanos>| {
            books.push((*tenant, *child, lease.has));
        };
        let now = Nanos(self.now);
        if id == ROOT {
            if let Some(root) = &self.root {
                root.for_each_lease(now, &resource, list);
            }
        } else if let Some(node) = &self.middle[&id].node {
            node.allocator().for_each_lease(now, &resource, list);
        }
        books
    }

    /// `docs/design/invariants.md`, T4, and how long each shortfall lasts.
    fn check(&mut self) {
        let now = Nanos(self.now);
        let (first, capacity) = self.capacities[0];
        self.peak = self.peak.max(self.total_held(first));

        let everything_runs =
            self.root.is_some() && self.middle.values().all(|it| it.node.is_some());
        let learns = |allocator: &Root| {
            let status = allocator.status(now, &first);
            status.is_some_and(|status| status.in_learning_mode)
        };
        let mut calm = everything_runs && !self.root.as_ref().is_some_and(learns);
        let mut booked: BTreeMap<(u8, char), u64> = BTreeMap::new();
        for parent in self.middle.keys().copied().chain([ROOT]) {
            for (tenant, child, has) in self.books(parent, first) {
                booked.insert((child, tenant), has);
            }
        }
        // More than what the parent has in its books.
        let over = |child: u8, tenant: char, holds: u64| {
            holds.saturating_sub(booked.get(&(child, tenant)).copied().unwrap_or(0))
        };
        let mut excess = 0;
        for id in self.middle.keys().copied().collect::<Vec<_>>() {
            let Some(node) = &self.middle[&id].node else {
                continue;
            };
            calm &= !learns(node.allocator());
            let mut out: BTreeMap<char, u64> = BTreeMap::new();
            for (tenant, _, has) in self.books(id, first) {
                *out.entry(tenant).or_default() += has;
            }
            for (tenant, out) in out {
                let own = node.allocator().parent_lease(now, &tenant, &first);
                let capacity = own.map_or(0, |lease| lease.capacity);
                let shortfall = out.saturating_sub(capacity);
                excess += shortfall + over(id, tenant, capacity);
                let cut = self.cuts.entry((id, tenant, first)).or_default();
                if capacity < cut.capacity {
                    cut.at = self.now;
                }
                cut.capacity = capacity;
                if shortfall > 0 && calm {
                    let level = self.middle[&id].level;
                    let longest = self.longest_shortfall.entry(level).or_default();
                    *longest = (*longest).max(self.now - cut.at);
                }
            }
        }
        for id in self.machines.keys() {
            for tenant in TENANTS {
                excess += over(*id, tenant, self.held(*id, tenant, first));
            }
        }
        let held = self.total_held(first);
        assert!(
            !calm || held <= capacity + excess,
            "{held} held at {}, and only {excess} above {capacity} are explained",
            self.now
        );
    }

    /// How long a child of a node at `level` waits between two requests.
    pub fn interval_below(&self, level: u32) -> u64 {
        ((self.refresh * SECOND) >> level).max(FLOOR)
    }

    /// `docs/design/tree.md`, "How fast the shares converge": the longest time, with
    /// `messages` for those on the way.
    pub fn convergence(&self, messages: u64) -> u64 {
        let depth = self.middle.values().map(|it| it.level).max().unwrap_or(0);
        3 * (0..=depth)
            .map(|it| self.interval_below(it) + messages)
            .sum::<u64>()
    }

    /// What the machines get from one allocator alone: the shares of each (tenant,
    /// resource) in the order of the machines.
    pub fn flat(&self, wants: &[(u8, u8, Vec<Want>)]) -> BTreeMap<(char, char, u8), u64> {
        let mut flat: Root = Allocator::new(Nanos(0), EqualWeights);
        for &(name, capacity) in &self.capacities {
            let config = self.config(capacity, 0);
            let config = config.with_learning_mode_duration(NanosDuration(0));
            flat.set_resource(Nanos(0), name, config);
        }
        if let Some(group) = self.group() {
            flat.set_group(group, Box::new(Drf));
        }
        let mut shares = BTreeMap::new();
        for _ in 0..4 {
            for (id, _, wants) in wants {
                let mut client: Client<u8, char, char, u64, Nanos> =
                    Client::new(*id, ClientConfig::default());
                for &(tenant, resource, wants) in wants {
                    client.add(Nanos(0), tenant, resource, wants);
                }
                let Some(request) = client.poll(Nanos(0)) else {
                    continue;
                };
                for grant in flat.on_request(Nanos(0), &request).grants {
                    shares.insert((grant.tenant, grant.resource, *id), grant.capacity);
                }
            }
        }
        shares
    }
}
