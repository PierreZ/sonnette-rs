//! Resource groups: `docs/design/dimensions.md`, "In the allocator", and
//! `docs/design/invariants.md`, I9.

use super::*;
use crate::{Drf, GroupAlgorithm, GroupClaim};

/// The writes and the bytes of the tests.
const GROUP: [char; 2] = ['b', 'w'];

/// An allocator without learning mode, with each resource on its own.
fn apart<W: Weights<u8>, const N: usize>(
    weights: W,
    capacities: [(char, u64); N],
) -> Tested<u8, W> {
    let mut allocator = Allocator::new(Nanos(0), weights);
    for (resource, capacity) in capacities {
        allocator.set_resource(Nanos(0), resource, config(capacity, FairShare));
    }
    allocator
}

/// 1 000 writes/s and 10 MB/s, decided together.
fn writes_and_bytes() -> Tested<u8, EqualWeights> {
    let mut allocator = apart(EqualWeights, [('w', 1000), ('b', 10_000_000)]);
    allocator.set_group(GROUP, Box::new(Drf));
    allocator
}

impl<W: Weights<u8>> Tested<u8, W> {
    /// One request of a client for one tenant. Returns the grants.
    fn ask_for<const N: usize>(
        &mut self,
        now: u64,
        (tenant, client): (u8, u8),
        wants: [(char, u64); N],
    ) -> [u64; N] {
        let entries = wants.map(|(resource, wants)| (tenant, resource, wants));
        let response = self.on_request(Nanos(now), &request(client, entries.to_vec()));
        let grants: Vec<u64> = response.grants.iter().map(|g| g.capacity).collect();
        grants
            .try_into()
            .expect("a grant for each configured resource")
    }

    fn release_of(&mut self, now: u64, (tenant, client): (u8, u8), resource: char) {
        let resources = vec![(tenant, resource)];
        self.on_release(Nanos(now), &Release { client, resources });
    }

    fn held_of(&self, key: (u8, u8), resource: char) -> Option<u64> {
        let lease = self.resources[&resource].books.get(&key);
        lease.map(|lease| lease.has)
    }

    fn books_of(&self, resource: char) -> u128 {
        self.resources[&resource].books.sum_has()
    }
}

const A: (u8, u8) = (0, 0);
const B: (u8, u8) = (1, 0);

/// `docs/design/dimensions.md`, "Examples", writes and bytes: tenant A writes
/// 2 kB at a time and tenant B 25 kB.
fn round<W: Weights<u8>>(allocator: &mut Tested<u8, W>, now: u64) -> [[u64; 2]; 2] {
    [
        allocator.ask_for(now, A, [('w', 1000), ('b', 2_000_000)]),
        allocator.ask_for(now, B, [('w', 400), ('b', 10_000_000)]),
    ]
}

/// A has one client, and its share is rounded down at both levels.
const TOGETHER: [[u64; 2]; 2] = [[714, 1_428_000], [286, 7_150_000]];
const APART: [[u64; 2]; 2] = [[600, 2_000_000], [400, 8_000_000]];

#[test]
fn a_group_shares_writes_and_bytes_by_the_dominant_share() {
    let mut allocator = writes_and_bytes();
    // The bound is per resource: B gets no write yet, but some bytes.
    assert_eq!(
        round(&mut allocator, 0),
        [[1000, 2_000_000], [0, 7_150_000]]
    );
    round(&mut allocator, 1);
    assert_eq!(round(&mut allocator, 2), TOGETHER);
}

#[test]
fn a_group_begins_and_ends_with_the_next_decision() {
    let mut allocator = apart(EqualWeights, [('w', 1000), ('b', 10_000_000)]);
    let settle = |allocator: &mut Tested<u8, _>| {
        round(allocator, 0);
        round(allocator, 0);
        round(allocator, 0)
    };
    assert_eq!(settle(&mut allocator), APART);
    allocator.set_group(GROUP, Box::new(Drf));
    // The leases are kept.
    assert_eq!(allocator.held_of(A, 'w'), Some(600));
    assert_eq!(settle(&mut allocator), TOGETHER);
    // Any resource stands for the group, and no other does.
    allocator.remove_group(&'x');
    assert_eq!(settle(&mut allocator), TOGETHER);
    allocator.remove_group(&'w');
    assert_eq!(allocator.held_of(A, 'w'), Some(714));
    assert_eq!(settle(&mut allocator), APART);
}

/// The first entry is already decided with the wants of the second one.
#[test]
fn the_entries_of_a_request_count_from_the_first_one() {
    let mut allocator = apart(EqualWeights, [('w', 100), ('b', 100)]);
    allocator.set_group(GROUP, Box::new(Drf));
    // It can do half of its work, so half of the writes are enough.
    assert_eq!(allocator.ask_for(0, A, [('w', 100), ('b', 200)]), [50, 100]);
    // An entry for another tenant is not its own.
    let mixed = vec![(1, 'w', 100), (2, 'b', 200)];
    let mut allocator = apart(EqualWeights, [('w', 100), ('b', 100)]);
    allocator.set_group(GROUP, Box::new(Drf));
    let response = allocator.on_request(Nanos(0), &request(0, mixed));
    assert_eq!(response.grants[0].capacity, 100);
}

#[test]
fn a_resource_that_is_not_named_keeps_its_last_known_wants() {
    let mut allocator = apart(EqualWeights, [('w', 100), ('b', 100)]);
    allocator.set_group(GROUP, Box::new(Drf));
    allocator.ask_for(0, A, [('w', 100), ('b', 200)]);
    assert_eq!(allocator.ask_for(10, A, [('w', 100)]), [50]);
    assert_eq!(allocator.held_of(A, 'b'), Some(100));
    // Until its lease expires.
    assert_eq!(allocator.ask_for(LEASE, A, [('w', 100)]), [50]);
    assert_eq!(allocator.ask_for(LEASE + 1, A, [('w', 100)]), [100]);
}

/// The lease of another client on a resource that the request does not name
/// must not count after its expiry.
#[test]
fn expired_leases_of_the_whole_group_are_cleaned() {
    let mut allocator = apart(EqualWeights, [('w', 100), ('b', 100)]);
    allocator.set_group(GROUP, Box::new(Drf));
    // B is held back by the bytes.
    allocator.ask_for(0, B, [('b', 400)]);
    allocator.ask_for(10, B, [('w', 100)]);
    let grant = |allocator: &mut Tested<u8, _>, now| {
        allocator.ask_for(now, A, [('w', 100)]);
        allocator.ask_for(now, B, [('w', 100)]);
        allocator.ask_for(now, A, [('w', 100)])
    };
    assert_eq!(grant(&mut allocator, LEASE), [80]);
    assert_eq!(grant(&mut allocator, LEASE + 1), [50]);
}

#[test]
fn a_release_of_one_resource_frees_the_others_from_it() {
    let mut allocator = apart(EqualWeights, [('w', 100), ('b', 100)]);
    allocator.set_group(GROUP, Box::new(Drf));
    allocator.ask_for(0, A, [('w', 100), ('b', 200)]);
    allocator.release_of(1, A, 'b');
    assert_eq!(allocator.ask_for(1, A, [('w', 100)]), [100]);
}

#[test]
fn a_new_capacity_moves_the_shares_of_the_whole_group() {
    let mut allocator = apart(EqualWeights, [('w', 100), ('b', 200)]);
    allocator.set_group(GROUP, Box::new(Drf));
    let wants = [('w', 100), ('b', 200)];
    assert_eq!(allocator.ask_for(0, A, wants), [100, 200]);
    allocator.set_resource(Nanos(1), 'b', config(50, FairShare));
    assert_eq!(allocator.ask_for(1, A, wants), [25, 50]);
    // OQ-S30: without bytes there is no work.
    allocator.set_resource(Nanos(2), 'b', config(0, FairShare));
    assert_eq!(allocator.ask_for(2, A, wants), [0, 0]);
}

#[test]
fn the_weights_apply_to_a_group() {
    // `docs/design/dimensions.md`, "Examples", weights: 85 for the tenant.
    let mut allocator = apart(Listed(vec![3, 1]), [('w', 100), ('b', 100)]);
    allocator.set_group(GROUP, Box::new(Drf));
    let round = |allocator: &mut Tested<u8, _>| {
        [
            allocator.ask_for(0, A, [('w', 100), ('b', 50)]),
            allocator.ask_for(0, B, [('w', 50), ('b', 100)]),
        ]
    };
    round(&mut allocator);
    round(&mut allocator);
    assert_eq!(round(&mut allocator), [[84, 42], [15, 30]]);
}

/// `docs/design/dimensions.md`, "The clients of a tenant".
#[test]
fn the_shares_of_a_tenant_are_split_between_its_clients() {
    let mut allocator = apart(EqualWeights, [('w', 100), ('b', 50)]);
    allocator.set_group(GROUP, Box::new(Drf));
    let round = |allocator: &mut Tested<u8, _>| {
        [
            allocator.ask_for(0, (0, 1), [('w', 100), ('b', 0)]),
            allocator.ask_for(0, (0, 2), [('w', 100), ('b', 100)]),
        ]
    };
    round(&mut allocator);
    round(&mut allocator);
    // 16 bytes/s of the tenant are left unused (OQ-S31).
    assert_eq!(round(&mut allocator), [[66, 0], [34, 34]]);
}

/// OQ-S33: the algorithm of the configuration is not used in a group, even one
/// that does not respect the capacity.
#[test]
fn the_algorithm_of_a_member_is_used_only_outside_the_group() {
    let mut allocator = apart(EqualWeights, [('w', 100)]);
    allocator.set_resource(Nanos(0), 'b', config(100, NoAlgorithm));
    allocator.set_group(GROUP, Box::new(Drf));
    assert_eq!(allocator.ask_for(0, A, [('b', 300)]), [100]);
    allocator.remove_group(&'b');
    assert_eq!(allocator.ask_for(0, A, [('b', 300)]), [300]);
}

#[test]
fn a_member_counts_only_while_it_is_configured() {
    let mut allocator = apart(EqualWeights, [('w', 100)]);
    allocator.set_group(GROUP, Box::new(Drf));
    let wants = [(0, 'w', 100), (0, 'b', 200)];
    let ask = |allocator: &mut Tested<u8, _>| {
        let response = allocator.on_request(Nanos(0), &request(0, wants.to_vec()));
        let grants = response.grants.iter();
        grants.map(|g| (g.resource, g.capacity)).collect::<Vec<_>>()
    };
    assert_eq!(ask(&mut allocator), [('w', 100)]);
    allocator.set_resource(Nanos(0), 'b', config(100, FairShare));
    assert_eq!(ask(&mut allocator), [('w', 50), ('b', 100)]);
    allocator.remove_resource(&'b');
    assert_eq!(ask(&mut allocator), [('w', 100)]);
    // It left the group for good.
    allocator.set_resource(Nanos(0), 'b', config(100, FairShare));
    assert_eq!(ask(&mut allocator), [('w', 100), ('b', 100)]);
}

/// Gives as many units as the group has resources.
#[derive(Debug)]
struct Size;

impl GroupAlgorithm<u64> for Size {
    fn shares(&self, capacities: &[u64], _: &[GroupClaim<u64>], _: usize) -> Vec<u64> {
        vec![capacities.len() as u64; capacities.len()]
    }
}

#[test]
fn a_resource_is_in_one_group_at_most() {
    let mut allocator = apart(EqualWeights, ['a', 'b', 'c', 'd'].map(|name| (name, 100)));
    // The size of the group of each resource, or 9 for one on its own.
    let sizes = |allocator: &mut Tested<u8, _>| {
        allocator.ask_for(0, A, ['a', 'b', 'c', 'd'].map(|name| (name, 9)))
    };
    allocator.set_group(['a', 'b', 'c'], Box::new(Size));
    assert_eq!(sizes(&mut allocator), [3, 3, 3, 9]);
    allocator.set_group(['d', 'c', 'c'], Box::new(Size));
    assert_eq!(sizes(&mut allocator), [2, 2, 2, 2]);
    allocator.set_group(['b', 'd'], Box::new(Size));
    assert_eq!(sizes(&mut allocator), [1, 2, 1, 2]);
    // The same resources with another algorithm, then nothing.
    allocator.set_group(['b', 'd'], Box::new(Drf));
    allocator.set_group([], Box::new(Size));
    assert_eq!(sizes(&mut allocator), [1, 9, 1, 9]);
    allocator.remove_group(&'a');
    assert_eq!(sizes(&mut allocator), [9, 9, 1, 9]);
}

/// Each resource has its own learning mode (OQ-S33).
#[test]
fn one_resource_of_a_group_can_learn_while_the_other_does_not() {
    let mut allocator = apart(EqualWeights, [('w', 100)]);
    allocator.set_resource(Nanos(0), 'b', learning_config(100, FairShare));
    allocator.set_group(GROUP, Box::new(Drf));
    let mut asked = request(0, vec![(0, 'w', 100), (0, 'b', 200)]);
    asked.resources[0].has = Some(7);
    asked.resources[1].has = Some(150);
    let mut ask = |now| {
        let grants = allocator.on_request(Nanos(now), &asked).grants;
        [grants[0].capacity, grants[1].capacity]
    };
    assert_eq!(ask(LEASE), [50, 150]);
    assert_eq!(ask(LEASE + 1), [50, 100]);
}

const RESOURCES: [char; 3] = ['x', 'y', 'z'];
/// What a client wants of each resource. `None`: it does not use it.
type Wants = [Option<u64>; 3];

#[derive(Clone, Copy, Debug)]
enum GroupOp {
    /// The third part is what the client says it has.
    Ask((u8, u8), Wants, Option<u64>),
    Release((u8, u8), usize),
    Tick,
    Wait(u64),
    SetCapacity(usize, u64),
    /// Of the resources that are marked.
    Group([bool; 3]),
    Ungroup(usize),
}

fn key() -> impl Strategy<Value = (u8, u8)> {
    (0..TENANTS, 0..CLIENTS)
}

fn some_wants() -> impl Strategy<Value = Wants> {
    prop::array::uniform3(prop::option::weighted(0.8, amount()))
}

fn group_ops() -> impl Strategy<Value = Vec<GroupOp>> {
    let has = prop::option::of(amount());
    let op = prop_oneof![
        8 => (key(), some_wants(), has).prop_map(|(key, w, has)| GroupOp::Ask(key, w, has)),
        1 => (key(), 0..3_usize).prop_map(|(key, i)| GroupOp::Release(key, i)),
        1 => Just(GroupOp::Tick),
        3 => (0..LEASE).prop_map(GroupOp::Wait),
        1 => (0..3_usize, amount()).prop_map(|(i, c)| GroupOp::SetCapacity(i, c)),
        1 => any::<[bool; 3]>().prop_map(GroupOp::Group),
        1 => (0..3_usize).prop_map(GroupOp::Ungroup),
    ];
    prop::collection::vec(op, 0..60)
}

/// The start of an allocator: weights, capacities, and which resources learn.
type Start = (Vec<u64>, [u64; 3], [bool; 3]);

fn start() -> impl Strategy<Value = Start> {
    let weights = prop::collection::vec(1..5_u64, usize::from(TENANTS));
    (weights, prop::array::uniform3(amount()), any::<[bool; 3]>())
}

/// Three resources, in one group at first, driven by [`GroupOp`]s.
struct Grouped {
    allocator: Tested<u8, Listed>,
    capacities: [u64; 3],
    now: u64,
}

impl Grouped {
    fn new((weights, capacities, learns): Start) -> Self {
        let mut allocator = Allocator::new(Nanos(0), Listed(weights));
        for i in 0..3 {
            let learning = NanosDuration(if learns[i] { LEASE } else { 0 });
            let config = config(capacities[i], FairShare).with_learning_mode_duration(learning);
            allocator.set_resource(Nanos(0), RESOURCES[i], config);
        }
        allocator.set_group(RESOURCES, Box::new(Drf));
        Self {
            allocator,
            capacities,
            now: 0,
        }
    }

    fn apply(&mut self, op: GroupOp) -> Vec<(char, u64)> {
        let now = Nanos(self.now);
        match op {
            GroupOp::Ask((tenant, client), wants, has) => {
                let entries = RESOURCES.into_iter().zip(wants);
                let entries = entries.filter_map(|(name, wants)| Some((tenant, name, wants?)));
                let mut request = request(client, entries.collect());
                for entry in &mut request.resources {
                    entry.has = has;
                }
                let grants = self.allocator.on_request(now, &request).grants;
                return grants.iter().map(|g| (g.resource, g.capacity)).collect();
            }
            GroupOp::Release(key, i) => self.allocator.release_of(self.now, key, RESOURCES[i]),
            GroupOp::Tick => self.allocator.on_tick(now),
            GroupOp::Wait(time) => self.now += time,
            GroupOp::SetCapacity(i, capacity) => {
                self.capacities[i] = capacity;
                let config = config(capacity, FairShare);
                self.allocator.set_resource(now, RESOURCES[i], config);
            }
            GroupOp::Group(marked) => {
                let members = RESOURCES.into_iter().zip(marked);
                let members = members.filter_map(|(name, marked)| marked.then_some(name));
                self.allocator.set_group(members, Box::new(Drf));
            }
            GroupOp::Ungroup(i) => self.allocator.remove_group(&RESOURCES[i]),
        }
        Vec::new()
    }

    fn books(&self) -> [u128; 3] {
        RESOURCES.map(|name| self.allocator.books_of(name))
    }

    /// What each client should hold when the three resources are one group.
    fn shares(&self, wants: &BTreeMap<(u8, u8), Wants>) -> BTreeMap<(u8, u8), Vec<u64>> {
        let plain = |wants: &Wants| wants.map(|wants| wants.unwrap_or(0));
        let mut tenants: BTreeMap<u8, Vec<(u8, [u64; 3])>> = BTreeMap::new();
        for (&(tenant, client), wants) in wants {
            let clients = tenants.entry(tenant).or_default();
            clients.push((client, plain(wants)));
        }
        let of_tenants: Vec<GroupClaim<u64>> = tenants
            .iter()
            .map(|(tenant, clients)| GroupClaim {
                wants: (0..3)
                    .map(|i| {
                        let wants = clients.iter().map(|(_, wants)| wants[i]);
                        wants.fold(0, u64::saturating_add)
                    })
                    .collect(),
                weight: self.allocator.weights.weight(tenant),
            })
            .collect();
        let mut shares = BTreeMap::new();
        for (i, (&tenant, clients)) in tenants.iter().enumerate() {
            let part = Drf.shares(&self.capacities, &of_tenants, i);
            let claims: Vec<GroupClaim<u64>> = clients
                .iter()
                .map(|(_, wants)| GroupClaim {
                    wants: wants.to_vec(),
                    weight: NonZeroU64::MIN,
                })
                .collect();
            for (j, &(client, _)) in clients.iter().enumerate() {
                shares.insert((tenant, client), Drf.shares(&part, &claims, j));
            }
        }
        shares
    }
}

/// As [`rounds`], for three resources.
type GroupRounds = (BTreeMap<(u8, u8), Wants>, Vec<Vec<(u8, u8)>>);

fn group_rounds() -> impl Strategy<Value = GroupRounds> {
    let wants = prop::collection::btree_map(key(), some_wants(), 1..=9);
    wants.prop_flat_map(|wants| {
        let keys: Vec<(u8, u8)> = wants.keys().copied().collect();
        let orders = prop::collection::vec(Just(keys).prop_shuffle(), 3);
        (Just(wants), orders)
    })
}

proptest! {
    /// `docs/design/invariants.md`, I1, on each resource, whatever the groups
    /// and the capacities do.
    #[test]
    fn the_books_of_each_resource_stay_within_its_capacity(
        (weights, capacities, _) in start(),
        ops in group_ops(),
    ) {
        let mut grouped = Grouped::new((weights, capacities, [false; 3]));
        for op in ops {
            let before = grouped.books();
            let grants = grouped.apply(op);
            let after = grouped.books();
            for i in 0..3 {
                let capacity = u128::from(grouped.capacities[i]);
                prop_assert!(after[i] <= before[i].max(capacity));
                let grant = grants.iter().find(|(name, _)| *name == RESOURCES[i]);
                if let (GroupOp::Ask(_, wants, _), Some(&(_, grant))) = (op, grant) {
                    let others = after[i] - u128::from(grant);
                    prop_assert!(Some(grant) <= wants[i]);
                    prop_assert!(u128::from(grant) <= capacity.saturating_sub(others));
                }
            }
        }
    }

    /// `docs/design/dimensions.md`, "Convergence", from any state: other
    /// groups, other capacities, learning mode.
    #[test]
    fn everybody_holds_its_drf_share_after_three_rounds(
        start in start(),
        ops in group_ops(),
        (wants, orders) in group_rounds(),
    ) {
        let mut grouped = Grouped::new(start);
        for op in ops {
            grouped.apply(op);
        }
        // Learning mode is over, and the leases of its end may still be there.
        grouped.now = grouped.now.max(LEASE + 1);
        grouped.apply(GroupOp::Group([true; 3]));
        // What nobody uses is released.
        for tenant in 0..TENANTS {
            for client in 0..CLIENTS {
                let used = wants.get(&(tenant, client)).copied().unwrap_or_default();
                for (i, used) in used.iter().enumerate() {
                    if used.is_none() {
                        grouped.apply(GroupOp::Release((tenant, client), i));
                    }
                }
            }
        }
        for key in orders.into_iter().flatten() {
            grouped.apply(GroupOp::Ask(key, wants[&key], None));
        }
        for (key, shares) in grouped.shares(&wants) {
            for i in 0..3 {
                let expected = wants[&key][i].map(|_| shares[i]);
                prop_assert_eq!(grouped.allocator.held_of(key, RESOURCES[i]), expected);
            }
        }
    }

    /// `docs/design/dimensions.md`, "In integers": unit for unit, at every
    /// step.
    #[test]
    fn a_group_of_one_resource_behaves_as_fair_share(
        (_, weights, capacity) in driven(),
        ops in ops(),
    ) {
        let mut alone = Driven::new(Kind::Fair, weights.clone(), capacity);
        let mut grouped = Driven::new(Kind::Fair, weights, capacity);
        grouped.allocator.set_group(['r'], Box::new(Drf));
        for op in ops {
            prop_assert_eq!(alone.apply(op), grouped.apply(op));
            let status = |driven: &Driven| driven.allocator.status(Nanos(driven.now), &'r');
            prop_assert_eq!(status(&alone), status(&grouped));
        }
    }

    /// The other resources of the program do not feel a group.
    #[test]
    fn a_resource_outside_the_group_is_not_affected(
        (weights, capacities, _) in start(),
        ops in group_ops(),
    ) {
        let mut alone = Grouped::new((weights.clone(), capacities, [false; 3]));
        alone.allocator.remove_group(&RESOURCES[0]);
        let mut grouped = Grouped::new((weights, capacities, [false; 3]));
        grouped.allocator.set_group([RESOURCES[0], RESOURCES[1]], Box::new(Drf));
        grouped.allocator.remove_group(&RESOURCES[2]);
        let outside = |grants: Vec<(char, u64)>| {
            grants.into_iter().find(|(name, _)| *name == RESOURCES[2])
        };
        for op in ops {
            if matches!(op, GroupOp::Group(_) | GroupOp::Ungroup(_)) {
                continue;
            }
            prop_assert_eq!(outside(alone.apply(op)), outside(grouped.apply(op)));
        }
    }

    #[test]
    fn a_group_is_deterministic(start in start(), ops in group_ops()) {
        let run = || {
            let mut grouped = Grouped::new(start.clone());
            let step = |&op: &GroupOp| (grouped.apply(op), grouped.books());
            ops.iter().map(step).collect::<Vec<_>>()
        };
        prop_assert_eq!(run(), run());
    }
}
