//! Changes, `take_over` and `give_up`: `docs/design/failover.md`, "Stored
//! leases".

use super::*;
use std::collections::BTreeSet;

type Change = LeaseChange<u8, u8, char, u64, NanosDuration>;
type Saved = SavedResource<u8, u8, u64, NanosDuration>;
type Stored = SavedLease<u8, u8, u64, NanosDuration>;

fn lease(tenant: u8, client: u8, has: u64, wants: u64, length: u64) -> Stored {
    SavedLease {
        tenant,
        client,
        has,
        wants,
        clients: NonZeroU64::MIN,
        lease_length: NanosDuration(length),
    }
}

/// What a program has saved, by applying the changes.
#[derive(Clone, Debug, Default, PartialEq)]
struct Storage {
    leases: BTreeMap<(char, u8, u8), Stored>,
    complete: BTreeSet<char>,
}

impl Storage {
    fn apply(&mut self, changes: Vec<Change>) {
        for change in changes {
            match change {
                LeaseChange::Set { resource, lease } => {
                    let key = (resource, lease.tenant, lease.client);
                    self.leases.insert(key, lease);
                }
                LeaseChange::Gone {
                    resource,
                    tenant,
                    client,
                } => {
                    let gone = self.leases.remove(&(resource, tenant, client));
                    assert!(gone.is_some(), "a lease that was never saved is gone");
                }
                LeaseChange::Cleared { resource } => {
                    self.leases.retain(|key, _| key.0 != resource);
                    self.complete.remove(&resource);
                }
                LeaseChange::Learning { resource } => {
                    self.complete.remove(&resource);
                }
                LeaseChange::Learned { resource } => {
                    assert!(self.complete.insert(resource), "complete twice");
                }
            }
        }
    }

    fn load(&self, resource: char) -> Saved {
        let leases = self.leases.iter().filter(|(key, _)| key.0 == resource);
        SavedResource {
            leases: leases.map(|(_, lease)| lease.clone()).collect(),
            complete: self.complete.contains(&resource),
        }
    }
}

fn recording(now: u64) -> Tested<u8, EqualWeights> {
    let mut allocator = Allocator::new(Nanos(now), EqualWeights);
    allocator.record_changes();
    allocator
}

/// An allocator that took over `'r'` with `saved`, and no learning mode in its
/// configuration.
fn taken(now: u64, saved: Saved) -> Tested<u8, EqualWeights> {
    let mut allocator = recording(0);
    allocator.take_over(Nanos(now), 'r', config(100, FairShare), saved);
    allocator
}

fn learns(allocator: &Tested<u8, EqualWeights>, now: u64) -> bool {
    let status = allocator.status(Nanos(now), &'r').unwrap();
    status.in_learning_mode
}

#[test]
fn nothing_is_recorded_by_default() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    allocator.ask(0, 0, 0, 80);
    assert_eq!(allocator.take_changes(), []);
}

#[test]
fn each_change_is_told_once() {
    let mut allocator = recording(0);
    let resource = 'r';
    let set = |has, wants| LeaseChange::Set {
        resource,
        lease: lease(1, 2, has, wants, LEASE),
    };
    allocator.set_resource(Nanos(0), resource, learning_config(100, FairShare));
    assert_eq!(
        allocator.take_changes(),
        [LeaseChange::Cleared { resource }]
    );
    allocator.ask(1, 1, 2, 80);
    assert_eq!(allocator.take_changes(), [set(0, 80)]);
    allocator.ask(2, 1, 2, 80);
    assert_eq!(allocator.take_changes(), []);
    // The first call after the end of learning mode says so.
    allocator.ask(LEASE + 1, 1, 2, 80);
    let learned = LeaseChange::Learned { resource };
    assert_eq!(allocator.take_changes(), [learned.clone(), set(80, 80)]);
    allocator.give_back(LEASE + 2, 1, 3);
    allocator.give_back(LEASE + 2, 1, 2);
    let gone = LeaseChange::Gone {
        resource,
        tenant: 1,
        client: 2,
    };
    assert_eq!(allocator.take_changes(), std::slice::from_ref(&gone));
    allocator.ask(LEASE + 3, 1, 2, 80);
    assert_eq!(allocator.take_changes(), [set(80, 80)]);
    allocator.on_tick(Nanos(2 * LEASE + 4));
    assert_eq!(allocator.take_changes(), [gone]);
    allocator.remove_resource(&resource);
    allocator.remove_resource(&resource);
    assert_eq!(
        allocator.take_changes(),
        [LeaseChange::Cleared { resource }]
    );
    // Without learning mode, a resource is complete from the start.
    allocator.set_resource(Nanos(0), resource, config(100, FairShare));
    let cleared = LeaseChange::Cleared { resource };
    assert_eq!(allocator.take_changes(), [cleared, learned]);
}

#[test]
fn a_longer_lease_is_saved_and_a_shorter_one_is_not() {
    let mut allocator = recording(0);
    let mut lengths = Vec::new();
    for (now, length) in (0..).zip([60, 30, 50, 60, 61, 60]) {
        let length = NanosDuration(length);
        let config =
            ResourceConfig::new(100, Box::new(FairShare), length, NanosDuration(REFRESH)).unwrap();
        let config = config.with_learning_mode_duration(NanosDuration::ZERO);
        allocator.set_resource(Nanos(now), 'r', config);
        allocator.ask(now, 1, 1, 80);
        for change in allocator.take_changes() {
            if let LeaseChange::Set { lease, .. } = change {
                lengths.push(lease.lease_length.0);
            }
        }
    }
    assert_eq!(lengths, [60, 61]);
}

#[test]
fn a_complete_resource_serves_at_once() {
    let saved = Saved {
        leases: vec![lease(1, 1, 70, 90, LEASE)],
        complete: true,
    };
    let mut allocator = taken(1000, saved);
    assert_eq!(allocator.take_changes(), []);
    assert!(!learns(&allocator, 1000));
    // The saved lease holds its capacity, and its wants count.
    assert_eq!(allocator.ask(1000, 2, 2, 100), 30);
    assert_eq!(allocator.ask(1001, 1, 1, 90), 50);
    assert_eq!(allocator.ask(1002, 2, 2, 100), 50);
}

#[test]
fn a_saved_lease_counts_from_the_load_for_its_whole_length() {
    let length = 3 * LEASE;
    let saved = Saved {
        leases: vec![lease(1, 1, 100, 100, length)],
        complete: true,
    };
    let mut allocator = taken(1000, saved);
    assert_eq!(allocator.ask(1000 + length, 2, 2, 100), 0);
    assert_eq!(allocator.ask(1001 + length, 2, 2, 100), 100);
}

/// The configuration has no learning mode, and the allocator is old.
#[test]
fn a_resource_that_is_not_complete_learns_from_the_load_on() {
    let empty = Saved::default();
    let known = Saved {
        leases: vec![lease(1, 1, 70, 90, LEASE)],
        complete: false,
    };
    let long = Saved {
        leases: vec![lease(1, 1, 70, 90, 2 * LEASE)],
        complete: false,
    };
    let resource = 'r';
    let cleared = LeaseChange::Cleared { resource };
    let learning = LeaseChange::Learning { resource };
    for (saved, change, length) in [
        (empty, cleared, LEASE),
        (known, learning.clone(), LEASE),
        (long, learning, 2 * LEASE),
    ] {
        let start = 1000;
        let mut allocator = taken(start, saved);
        assert_eq!(allocator.take_changes(), [change]);
        assert_eq!(allocator.ask(start + 1, 2, 2, 100), 0);
        assert!(learns(&allocator, start + length));
        assert!(!learns(&allocator, start + length + 1));
        allocator.on_tick(Nanos(start + length + 1));
        let changes = allocator.take_changes();
        assert!(changes.contains(&LeaseChange::Learned { resource }));
    }
}

#[test]
fn a_longer_learning_mode_can_be_configured() {
    let mut allocator = recording(0);
    let config =
        learning_config(100, FairShare).with_learning_mode_duration(NanosDuration(2 * LEASE));
    allocator.take_over(Nanos(1000), 'r', config, Saved::default());
    assert!(learns(&allocator, 1000 + 2 * LEASE));
    assert!(!learns(&allocator, 1001 + 2 * LEASE));
}

/// `docs/design/ring.md`, "A resource moves": no storage at all.
#[test]
fn a_resource_moves_between_two_allocators() {
    let mut old = allocator(EqualWeights, 100, FairShare);
    assert_eq!(old.ask(500, 1, 1, 100), 100);
    let config = old.give_up(&'r').expect("it has the resource");
    assert!(old.give_up(&'r').is_none());
    let nothing = request(1, vec![(1_u8, 'r', 100)]);
    assert_eq!(old.on_request(Nanos(501), &nothing).grants, []);

    let mut new: Tested<u8, EqualWeights> = Allocator::new(Nanos(0), EqualWeights);
    new.take_over(Nanos(501), 'r', config, Saved::default());
    assert_eq!(new.ask(502, 2, 2, 100), 0);
    let mut claim = nothing;
    claim.resources[0].has = Some(100);
    assert_eq!(new.on_request(Nanos(510), &claim).grants[0].capacity, 100);
    assert_eq!(new.ask(501 + LEASE, 2, 2, 100), 0);
    assert_eq!(new.ask(502 + LEASE, 1, 1, 100), 50);
    assert_eq!(new.ask(503 + LEASE, 2, 2, 100), 50);
}

#[test]
fn a_resource_that_is_given_up_leaves_no_change() {
    let mut allocator = recording(0);
    for resource in ['r', 's'] {
        allocator.set_resource(Nanos(0), resource, config(100, FairShare));
    }
    allocator.take_changes();
    let both = request(1, vec![(1, 'r', 10), (1, 's', 10)]);
    allocator.on_request(Nanos(1), &both);
    let config = allocator.give_up(&'r').expect("it has the resource");
    let changes = allocator.take_changes();
    assert_eq!(
        changes.iter().map(Change::resource).collect::<Vec<_>>(),
        [&'s']
    );
    // Neither do the changes of before a load.
    allocator.take_over(Nanos(2), 'r', config, Saved::default());
    allocator.ask(3, 1, 1, 10);
    let config = learning_config(100, FairShare);
    allocator.take_over(Nanos(4), 'r', config, Saved::default());
    let cleared = LeaseChange::Cleared { resource: 'r' };
    assert_eq!(allocator.take_changes(), [cleared]);
}

#[test]
fn a_group_outlives_a_resource_that_is_given_up() {
    let mut allocator: Tested<u8, _> = Allocator::new(Nanos(0), EqualWeights);
    allocator.set_group(['r', 's'], Box::new(crate::Drf));
    for resource in ['r', 's'] {
        allocator.set_resource(Nanos(0), resource, config(100, FairShare));
        allocator.give_up(&resource);
        assert_eq!(allocator.group(&resource), ['r', 's']);
    }
    assert_eq!(allocator.group(&'x'), ['x']);
    allocator.remove_resource(&'r');
    assert_eq!(allocator.group(&'s'), ['s']);
}

#[derive(Clone, Copy, Debug)]
enum Call {
    /// The resource, the tenant, the client, wants and has.
    Ask(char, u8, u8, u64, Option<u64>),
    Release(char, u8, u8),
    Tick,
    Wait(u64),
    /// A new capacity, and a new lease length.
    Configure(char, u64, u64),
    Remove(char),
    /// Another allocator starts with what is saved.
    Restart,
}

fn call() -> impl Strategy<Value = Call> {
    let resource = || prop::sample::select(vec!['r', 's']);
    prop_oneof![
        10 => (resource(), 0..TENANTS, 0..CLIENTS, amount(), prop::option::of(amount()))
            .prop_map(|(r, t, c, wants, has)| Call::Ask(r, t, c, wants, has)),
        2 => (resource(), 0..TENANTS, 0..CLIENTS).prop_map(|(r, t, c)| Call::Release(r, t, c)),
        1 => Just(Call::Tick),
        3 => (0..LEASE).prop_map(Call::Wait),
        1 => (resource(), amount(), REFRESH..2 * LEASE)
            .prop_map(|(r, capacity, length)| Call::Configure(r, capacity, length)),
        1 => resource().prop_map(Call::Remove),
        1 => Just(Call::Restart),
    ]
}

proptest! {
    /// The changes, applied to nothing, give the content of the allocator
    /// without the times. Also in a group.
    #[test]
    fn the_changes_are_the_content(
        grouped: bool,
        calls in prop::collection::vec(call(), 0..60),
    ) {
        let mut storage = Storage::default();
        let mut now = 0;
        let fresh = |now| {
            let mut allocator = recording(now);
            if grouped {
                allocator.set_group(['r', 's'], Box::new(crate::Drf));
            }
            allocator
        };
        let mut allocator = fresh(0);
        for resource in ['r', 's'] {
            allocator.set_resource(Nanos(0), resource, learning_config(100, FairShare));
        }
        for call in calls {
            match call {
                Call::Ask(resource, tenant, client, wants, has) => {
                    let mut request = request(client, vec![(tenant, resource, wants)]);
                    request.resources[0].has = has;
                    allocator.on_request(Nanos(now), &request);
                }
                Call::Release(resource, tenant, client) => {
                    let resources = vec![(tenant, resource)];
                    allocator.on_release(Nanos(now), &Release { client, resources });
                }
                Call::Tick => allocator.on_tick(Nanos(now)),
                Call::Wait(time) => now += time,
                Call::Configure(resource, capacity, length) => {
                    let (length, refresh) = (NanosDuration(length), NanosDuration(REFRESH));
                    let config =
                        ResourceConfig::new(capacity, Box::new(FairShare), length, refresh)
                            .expect("a valid config");
                    allocator.set_resource(Nanos(now), resource, config);
                }
                Call::Remove(resource) => allocator.remove_resource(&resource),
                Call::Restart => {
                    storage.apply(allocator.take_changes());
                    let resources: Vec<_> = allocator.resources().copied().collect();
                    let mut next = fresh(now);
                    for resource in resources {
                        let config = allocator.give_up(&resource).expect("it is configured");
                        next.take_over(Nanos(now), resource, config, storage.load(resource));
                    }
                    allocator = next;
                }
            }
            storage.apply(allocator.take_changes());
            let mut content = BTreeMap::new();
            let mut learned = BTreeSet::new();
            for (name, resource) in &allocator.resources {
                if resource.learned {
                    learned.insert(*name);
                }
                for ((tenant, client), lease) in resource.books.iter() {
                    let known = (lease.has, lease.wants, lease.clients);
                    content.insert((*name, *tenant, *client), known);
                    // What is saved lasts at least as long.
                    let saved = &storage.leases[&(*name, *tenant, *client)];
                    prop_assert!(lease.expiry <= Nanos(now + saved.lease_length.0));
                }
            }
            let saved = storage.leases.iter();
            let saved: BTreeMap<_, _> = saved
                .map(|(key, it)| (*key, (it.has, it.wants, it.clients)))
                .collect();
            prop_assert_eq!(saved, content);
            prop_assert_eq!(&storage.complete, &learned);
        }
    }
}
