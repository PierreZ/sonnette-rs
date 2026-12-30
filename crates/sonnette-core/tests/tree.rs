//! A root, an allocator that has its capacity from it, and the machines below, on
//! clocks that drift and a network that loses and delays messages:
//! `docs/design/invariants.md`, T1 and T3.
//!
//! The harness does by hand what a node of a tree does: a [`Client`] asks the root
//! for the sums of what the machines want.

use proptest::prelude::*;
use sonnette_core::{
    Allocator, Client, ClientConfig, EqualWeights, FairShare, Nanos, NanosDuration, ParentLease,
    Request, ResourceConfig, Response, Timestamp,
};
use std::collections::BTreeMap;
use std::num::NonZeroU64;

const RESOURCE: char = 'r';
const TENANTS: u8 = 2;
const MACHINES: u8 = 3;
const NODE: u8 = 100;
/// The tenth of a second: the length of a step.
const STEP: u64 = 100_000_000;
const DRIFT: u32 = 50_000;

type Tree = Allocator<u8, u8, char, u64, Nanos>;
type Asks = Request<u8, u8, char, u64>;
type Answer = Response<u8, char, u64, NanosDuration>;

/// The clock of one process: its origin, and its rate in parts per million.
#[derive(Clone, Copy, Debug)]
struct Clock(u64, u64);

impl Clock {
    fn read(self, world: u64) -> Nanos {
        let run = u128::from(world) * u128::from(self.1) / 1_000_000;
        Nanos(self.0 + u64::try_from(run).expect("a short run"))
    }
}

fn clock() -> impl Strategy<Value = Clock> {
    let rate = prop_oneof![Just(950_000), Just(1_050_000), 950_000..=1_050_000_u64];
    (0..1_000_000_000_000_u64, rate).prop_map(|(origin, rate)| Clock(origin, rate))
}

/// What happens to a message: its delay in steps, or none if it is lost.
type Fate = Option<u64>;

fn fate() -> impl Strategy<Value = Fate> {
    prop_oneof![
        6 => (0..3_u64).prop_map(Some),
        2 => (0..60_u64).prop_map(Some),
        1 => Just(None),
    ]
}

enum Message {
    /// To the root, or to the node.
    Ask(Asks),
    /// To this client.
    Tell(u8, Answer),
}

struct World {
    step: u64,
    clocks: BTreeMap<u8, Clock>,
    root_clock: Clock,
    root: Tree,
    node: Tree,
    above: Client<u8, u8, char, u64, Nanos>,
    machines: BTreeMap<u8, Client<u8, u8, char, u64, Nanos>>,
    network: BTreeMap<(u64, u64), Message>,
    fates: Vec<Fate>,
    sent: u64,
    /// The node does not hear the root.
    cut: bool,
}

fn config(refresh: u64) -> ResourceConfig<u64, NanosDuration> {
    let (lease, refresh) = (
        NanosDuration::from_secs(60),
        NanosDuration::from_secs(refresh),
    );
    ResourceConfig::new(100, Box::new(FairShare), lease, refresh)
        .expect("a valid configuration")
        .with_learning_mode_duration(NanosDuration(0))
}

fn client(id: u8) -> Client<u8, u8, char, u64, Nanos> {
    Client::new(id, ClientConfig::default().with_max_clock_drift(DRIFT))
}

impl World {
    fn new(clocks: &[Clock], fates: Vec<Fate>) -> Self {
        let (root_clock, node_clock) = (clocks[0], clocks[1]);
        let mut root = Allocator::new(root_clock.read(0), EqualWeights);
        root.set_resource(root_clock.read(0), RESOURCE, config(20));
        let mut node = Allocator::new(node_clock.read(0), EqualWeights);
        let below = config(10).with_capacity_from_parent();
        node.set_resource(node_clock.read(0), RESOURCE, below);
        let ids = [NODE].into_iter().chain(0..MACHINES);
        Self {
            step: 0,
            clocks: ids.zip(clocks[1..].iter().copied()).collect(),
            root_clock,
            root,
            node,
            above: client(NODE),
            machines: (0..MACHINES).map(|id| (id, client(id))).collect(),
            network: BTreeMap::new(),
            fates,
            sent: 0,
            cut: false,
        }
    }

    fn at(&self, process: u8) -> Nanos {
        self.clocks[&process].read(self.step * STEP)
    }

    fn send(&mut self, message: Message) {
        let index = usize::try_from(self.sent).expect("few messages") % self.fates.len();
        self.sent += 1;
        if let Some(delay) = self.fates[index] {
            self.network.insert((self.step + delay, self.sent), message);
        }
    }

    fn set_wants(&mut self, machine: u8, tenant: u8, wants: u64) {
        let now = self.at(machine);
        let client = self.machines.get_mut(&machine).expect("it runs");
        if !client.add(now, tenant, RESOURCE, wants) {
            client.set_wants(now, &tenant, &RESOURCE, wants);
        }
    }

    /// The node asks for the sums of what is below it.
    fn ask_the_root(&mut self) {
        let now = self.at(NODE);
        let mut below: BTreeMap<u8, (u64, u64)> = (0..TENANTS).map(|it| (it, (0, 0))).collect();
        self.node
            .for_each_lease(now, &RESOURCE, |tenant, _, lease| {
                let (wants, clients) = below.get_mut(tenant).expect("a known tenant");
                *wants += lease.wants;
                *clients += if lease.wants > 0 {
                    lease.clients.get()
                } else {
                    0
                };
            });
        for (tenant, (wants, _)) in &below {
            if !self.above.add(now, *tenant, RESOURCE, *wants) {
                self.above.set_wants(now, tenant, &RESOURCE, *wants);
            }
        }
        if let Some(mut request) = self.above.poll(now) {
            for entry in &mut request.resources {
                let clients = below[&entry.tenant].1;
                entry.clients = NonZeroU64::new(clients).unwrap_or(NonZeroU64::MIN);
            }
            self.send(Message::Ask(request));
        }
    }

    fn deliver(&mut self, message: Message) {
        match message {
            Message::Ask(request) if request.client == NODE => {
                let now = self.root_clock.read(self.step * STEP);
                let answer = self.root.on_request(now, &request);
                self.send(Message::Tell(NODE, answer));
            }
            Message::Ask(request) => {
                let answer = self.node.on_request(self.at(NODE), &request);
                self.send(Message::Tell(request.client, answer));
            }
            Message::Tell(NODE, _) if self.cut => {}
            Message::Tell(NODE, answer) => {
                let now = self.at(NODE);
                self.above.on_response(now, &answer);
                for grant in &answer.grants {
                    if let Some(lease) = self.above.lease(now, &grant.tenant, &RESOURCE) {
                        let lease = ParentLease {
                            capacity: lease.capacity,
                            expiry: lease.expiry,
                            safe_capacity: grant.safe_capacity,
                        };
                        self.node
                            .set_parent_lease(now, grant.tenant, &RESOURCE, lease);
                    }
                }
            }
            Message::Tell(machine, answer) => {
                let now = self.at(machine);
                let client = self.machines.get_mut(&machine).expect("it runs");
                client.on_response(now, &answer);
            }
        }
    }

    /// One step of time. Returns how many leases the machines hold after it.
    fn advance(&mut self) -> Result<usize, TestCaseError> {
        self.step += 1;
        while let Some(entry) = self.network.first_entry() {
            if entry.key().0 > self.step {
                break;
            }
            let message = entry.remove();
            self.deliver(message);
        }
        self.ask_the_root();
        for machine in 0..MACHINES {
            let now = self.at(machine);
            let client = self.machines.get_mut(&machine).expect("it runs");
            if let Some(request) = client.poll(now) {
                self.send(Message::Ask(request));
            }
        }
        self.check()
    }

    /// While a machine holds a lease, the node counts it and has a lease of its own,
    /// and the root counts that one.
    fn check(&self) -> Result<usize, TestCaseError> {
        let counted = |allocator: &Tree, now, tenant, client| {
            let mut counted = None;
            allocator.for_each_lease(now, &RESOURCE, |t, c, lease| {
                if (*t, *c) == (tenant, client) {
                    counted = Some(lease.has);
                }
            });
            counted
        };
        let mut held = 0;
        for tenant in 0..TENANTS {
            for (id, machine) in &self.machines {
                if machine.lease(self.at(*id), &tenant, &RESOURCE).is_none() {
                    continue;
                }
                held += 1;
                let node_now = self.at(NODE);
                prop_assert!(counted(&self.node, node_now, tenant, *id).is_some());
                let own = self.node.parent_lease(node_now, &tenant, &RESOURCE);
                prop_assert!(own.is_some(), "a lease outlives the one above");
                let root_now = self.root_clock.read(self.step * STEP);
                prop_assert!(counted(&self.root, root_now, tenant, NODE).is_some());
            }
        }
        Ok(held)
    }
}

/// The wants of a machine for a tenant change after some steps.
type Change = (u64, u8, u8, u64);

fn change() -> impl Strategy<Value = Change> {
    (0..400_u64, 0..MACHINES, 0..TENANTS, 0..150_u64)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// After the changes the root is cut off, so every lease comes to its end.
    #[test]
    fn no_lease_outlives_the_one_above(
        clocks in prop::collection::vec(clock(), 2 + usize::from(MACHINES)),
        fates in prop::collection::vec(fate(), 1..200),
        changes in prop::collection::vec(change(), 1..12),
    ) {
        let mut world = World::new(&clocks, fates);
        for (wait, machine, tenant, wants) in changes {
            world.set_wants(machine, tenant, wants);
            for _ in 0..wait {
                world.advance()?;
            }
        }
        world.cut = true;
        let mut held = 0;
        for _ in 0..700 {
            held = world.advance()?;
        }
        prop_assert_eq!(held, 0, "a machine holds a lease that nobody backs");
    }
}

/// `docs/design/tree.md`, "Example: the parent is gone": with clocks that agree, the
/// machines have a lease until just before the end of that of the node.
#[test]
fn the_machines_use_the_lease_of_the_node_to_its_end() {
    let clocks = [Clock(0, 1_000_000); 2 + MACHINES as usize];
    let mut world = World::new(&clocks, vec![Some(0)]);
    world.set_wants(0, 0, 80);
    let mut last_held = 0;
    for _ in 0..1500 {
        // The root is gone after 40 s.
        world.cut = world.step > 400;
        if world.advance().expect("the invariants hold") > 0 {
            last_held = world.step;
        }
    }
    let now = Nanos(last_held * STEP);
    // Asked at 40 s at the latest, for 60 s less the drift.
    let end = Nanos::from_secs(40).saturating_add(NanosDuration::from_secs(55));
    assert!(now > Nanos::from_secs(70) && now < end, "{now:?}");
}
