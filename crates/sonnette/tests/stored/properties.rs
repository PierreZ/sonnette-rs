//! Any sequence of requests, failures, restarts and takeovers.

use crate::harness::*;
use proptest::prelude::*;
use sonnette::prelude::*;
use sonnette::{Drf, Load, Loaded, StoredAllocator};
use std::collections::BTreeMap;
use std::rc::Rc;

const CLIENTS: u8 = 4;
const CAPACITY: u64 = 100;
const RESOURCES: [char; 2] = ['r', 's'];

#[derive(Clone, Debug)]
enum Op {
    Ask {
        client: u8,
        /// At the owner, or at the one that was the owner before.
        at_owner: bool,
        wants: [u64; 2],
        /// The seconds until the decision, during the save, and until the answer
        /// arrives.
        delays: [u64; 3],
        fate: Fate,
        /// The other allocator loads between the decision and its save.
        intruded: bool,
        lost: bool,
    },
    Release(u8),
    Tick(Fate),
    Wait(u64),
    /// The owner crashes, and starts again after these seconds.
    Restart(u64),
    /// The other allocator loads everything. The owner knows it, or not.
    Takeover {
        told: bool,
    },
}

fn fate() -> impl Strategy<Value = Fate> {
    prop_oneof![
        6 => Just(Fate::Works),
        1 => any::<bool>().prop_map(|written| Fate::Fails { written }),
        1 => any::<bool>().prop_map(|written| Fate::Hangs { written }),
    ]
}

fn ask() -> impl Strategy<Value = Op> {
    (
        0..CLIENTS,
        prop::bool::weighted(0.8),
        // Few values, so that many refreshes change nothing.
        [
            prop::sample::select(vec![0, 30, 70, 100]),
            prop::sample::select(vec![0, 50, 100]),
        ],
        [0..3_u64, 0..10_u64, 0..3_u64],
        fate(),
        prop::bool::weighted(0.1),
        prop::bool::weighted(0.1),
    )
        .prop_map(
            |(client, at_owner, wants, delays, fate, intruded, lost)| Op::Ask {
                client,
                at_owner,
                wants,
                delays,
                fate,
                intruded,
                lost,
            },
        )
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        12 => ask(),
        1 => (0..CLIENTS).prop_map(Op::Release),
        1 => fate().prop_map(Op::Tick),
        5 => (0..LEASE).prop_map(Op::Wait),
        1 => (0..LEASE).prop_map(Op::Restart),
        1 => any::<bool>().prop_map(|told| Op::Takeover { told }),
    ]
}

/// What a client holds of one resource, as it counts it.
#[derive(Clone, Copy, Debug)]
struct Held {
    capacity: u64,
    /// When it sent the request. It uses the lease for less than one length.
    sent: u64,
}

struct World {
    now: u64,
    storage: Rc<Scripted>,
    grouped: bool,
    allocators: [Tested; 2],
    /// Who has to serve, by the list.
    owner: usize,
    /// Who loaded each resource last.
    loader: BTreeMap<char, usize>,
    /// The version of the list. Each takeover is a new list.
    version: u64,
    held: BTreeMap<(u8, char), Held>,
}

impl World {
    fn new(grouped: bool) -> Self {
        let storage = Rc::new(Scripted::default());
        let mut world = Self {
            now: 0,
            allocators: [
                Self::allocator(&storage, grouped),
                Self::allocator(&storage, grouped),
            ],
            storage,
            grouped,
            owner: 0,
            loader: BTreeMap::new(),
            version: 0,
            held: BTreeMap::new(),
        };
        world.load_all();
        world
    }

    fn allocator(storage: &Rc<Scripted>, grouped: bool) -> Tested {
        let mut allocator = StoredAllocator::new(at(0), EqualWeights, Rc::clone(storage));
        for resource in RESOURCES {
            allocator.set_resource(at(0), resource, config(CAPACITY));
        }
        if grouped {
            allocator.set_group(RESOURCES, Box::new(Drf));
        }
        allocator
    }

    /// The owner loads all that it does not have. It may not know yet that it has
    /// lost something under an earlier list.
    fn load_all(&mut self) {
        let second = self.now;
        let owner = &mut self.allocators[self.owner];
        for resource in RESOURCES {
            if let Some(load) = owner.begin_load(&resource) {
                self.loader
                    .extend(load.resources.iter().map(|it| (*it, self.owner)));
            }
            assert_eq!(now(owner.load(|| at(second), &resource)), Ok(true));
        }
    }

    /// The other allocator gets a new list, in which it is the owner. So does the
    /// owner, if it is `told`.
    fn new_list(&mut self, told: bool) -> usize {
        self.version += 1;
        let next = 1 - self.owner;
        if told {
            let old = &mut self.allocators[self.owner];
            old.set_list_version(self.version);
            for resource in RESOURCES {
                old.give_up(&resource);
            }
        }
        let next_one = &mut self.allocators[next];
        next_one.set_list_version(self.version);
        for resource in RESOURCES {
            // It may have given them up earlier.
            next_one.set_resource(at(self.now), resource, config(CAPACITY));
        }
        next
    }

    fn held(&self, client: u8, resource: char) -> Option<u64> {
        let held = self.held.get(&(client, resource))?;
        (self.now < held.sent + LEASE).then_some(held.capacity)
    }

    fn ask(&mut self, op: &Op) {
        let &Op::Ask {
            client,
            at_owner,
            wants,
            delays,
            fate,
            intruded,
            lost,
        } = op
        else {
            return;
        };
        let sent = self.now;
        let entries = [0, 1].map(|i| {
            let resource = RESOURCES[i];
            (resource, wants[i], self.held(client, resource))
        });
        let request = request(client, &entries);
        let asked = if at_owner { self.owner } else { 1 - self.owner };

        let mut intruder: Option<(usize, Option<Load<char>>)> = None;
        if intruded && asked == self.owner {
            let next = self.new_list(false);
            // One load for each save, so only one resource without the group.
            let load = self.allocators[next].begin_load(&'r');
            self.storage.intruder.borrow_mut().clone_from(&load);
            intruder = Some((next, load));
        }

        self.now += delays[0];
        self.storage.next(fate);
        let answer = once(self.allocators[asked].on_request(at(self.now), &request));
        // An allocator that owns nothing does not save.
        self.storage.fates.borrow_mut().clear();
        self.now += delays[1];
        if let Some((next, load)) = intruder {
            // Nothing was saved, so nobody has loaded yet.
            let stored = self.storage.intruder.take().map(|load| {
                now(sonnette::LeaseStorage::load(
                    &self.storage.memory,
                    &load.resources,
                    load.version,
                ))
                .expect("it cannot fail")
            });
            let loaded: Option<Loaded<_, _, _>> = self.storage.intruded.take().or(stored);
            if let (Some(load), Some(loaded)) = (load, loaded) {
                assert!(self.allocators[next].finish_load(at(self.now), &load, loaded));
                self.loader
                    .extend(load.resources.iter().map(|it| (*it, next)));
            }
            self.owner = next;
            self.load_all();
        }
        let Some(Ok(answer)) = answer else {
            return;
        };
        for (resource, capacity) in grants(&answer) {
            // Rule 1. Later owners keep it, or have heard from the client since.
            if intruder_free(intruded, resource, self.grouped) {
                assert_eq!(self.storage.has(resource, client, client), Some(capacity));
            }
        }
        self.now += delays[2];
        if lost {
            return;
        }
        for (resource, capacity) in grants(&answer) {
            self.held
                .insert((client, resource), Held { capacity, sent });
        }
    }

    fn follow(&mut self, op: &Op) {
        match *op {
            Op::Ask { .. } => self.ask(op),
            Op::Release(client) => {
                self.held.retain(|key, _| key.0 != client);
                let resources = RESOURCES.map(|resource| (client, resource)).to_vec();
                let release = Release { client, resources };
                self.allocators[self.owner].on_release(at(self.now), &release);
            }
            Op::Tick(fate) => {
                self.storage.next(fate);
                let _ = once(self.allocators[self.owner].on_tick(at(self.now)));
                self.storage.fates.borrow_mut().clear();
            }
            Op::Wait(seconds) => self.now += seconds,
            Op::Restart(seconds) => {
                self.now += seconds;
                let mut next = Self::allocator(&self.storage, self.grouped);
                next.set_list_version(self.version);
                self.allocators[self.owner] = next;
                self.load_all();
            }
            Op::Takeover { told } => self.owner = self.new_list(told),
        }
        self.load_all();
    }

    /// After a load, no client uses a lease that the allocator counts as free.
    /// In learning mode it grants nothing, so nothing is free.
    fn check(&self) {
        for resource in RESOURCES {
            let owner = self.allocators[self.loader[&resource]].allocator();
            // Not served: it was told to give it up.
            let status = owner.status(at(self.now), &resource);
            if status.is_none_or(|status| status.in_learning_mode) {
                continue;
            }
            let mut booked = Vec::new();
            owner.for_each_lease(at(self.now), &resource, |_, client, _| booked.push(*client));
            for client in 0..CLIENTS {
                if self.held(client, resource).is_some() {
                    assert!(
                        booked.contains(&client),
                        "client {client} uses a lease of {resource} that is free"
                    );
                }
            }
        }
    }
}

/// Whether nobody loaded this resource while its answer was saved.
fn intruder_free(intruded: bool, resource: char, grouped: bool) -> bool {
    !intruded || (resource == 's' && !grouped)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn no_lease_in_use_is_free(
        grouped: bool,
        ops in prop::collection::vec(op(), 0..80),
    ) {
        let mut world = World::new(grouped);
        for op in &ops {
            world.follow(op);
            world.check();
        }
    }
}
